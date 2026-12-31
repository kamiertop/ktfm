use super::App;
use crate::app::browser::{BrowsePosition, PaneBrowseState, PendingSelection};
use gpui_kit::Window;
use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use settings::config::tab::Location;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// 历史条目记录离开位置时的选区与滚动锚点。
#[derive(Clone)]
struct HistoryEntry {
    location: Location,
    position: Option<BrowsePosition>,
}

impl HistoryEntry {
    fn new(location: Location) -> Self {
        Self {
            location,
            position: None,
        }
    }
}

pub(in crate::app) struct PaneNavigation {
    pub(in crate::app) show_hidden: bool,
    pub(super) browse_state: Option<PaneBrowseState>,
    pub(super) initial_selection: Vec<PathBuf>,
    pub(in crate::app) suspended: bool,
    history: Vec<HistoryEntry>,
    index: usize,
}

impl PaneNavigation {
    pub(in crate::app) fn new(location: Option<Location>) -> Self {
        Self {
            show_hidden: false,
            browse_state: None,
            initial_selection: Vec::new(),
            suspended: false,
            history: location.into_iter().map(HistoryEntry::new).collect(),
            index: 0,
        }
    }

    pub(super) fn copy_for_window(&self) -> Self {
        Self {
            history: self.history.clone(),
            browse_state: self.browse_state.clone(),
            initial_selection: self.initial_selection.clone(),
            index: self.index,
            show_hidden: self.show_hidden,
            suspended: false,
        }
    }

    pub(in crate::app) fn location(&self) -> Option<&Location> {
        self.history.get(self.index).map(|entry| &entry.location)
    }

    fn visit(&mut self, location: Location) {
        self.history.truncate(self.index + 1);
        self.history.push(HistoryEntry::new(location));
        self.index = self.history.len() - 1;
    }

    fn remove_mount_locations(&mut self, mountpoint: &Path, destination: &Path) -> bool {
        let is_on_mount = |location: &Location| matches!(location, Location::Directory { path } if path.0.starts_with(mountpoint));
        let current_removed = self.location().is_some_and(is_on_mount);
        let index = self
            .history
            .iter()
            .take(self.index)
            .filter(|entry| !is_on_mount(&entry.location))
            .count();
        self.history.retain(|entry| !is_on_mount(&entry.location));
        self.index = index;
        if current_removed {
            self.history.insert(
                index,
                HistoryEntry::new(Location::directory(destination.to_owned())),
            );
            self.browse_state = None;
            self.initial_selection.clear();
            self.suspended = false;
        }
        current_removed
    }
}

impl App {
    pub(in crate::app) fn leave_unmounted_volume(
        &mut self,
        mountpoint: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recent_directories.remove_under(mountpoint);
        self.close_file_name_on_mount(mountpoint, window, cx);
        let destination = self
            .home()
            .filter(|home| !home.starts_with(mountpoint))
            .unwrap_or_else(|| Path::new("/"))
            .to_owned();
        let mut reloaded = Vec::new();
        for pane in &mut self.tabs[self.active_tab].panes {
            if pane
                .navigation
                .remove_mount_locations(mountpoint, &destination)
            {
                reloaded.push(pane.id);
            }
        }
        for pane in self
            .tabs
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| *i != self.active_tab)
            .flat_map(|(_, tab)| &mut tab.panes)
        {
            if pane
                .navigation
                .remove_mount_locations(mountpoint, &destination)
            {
                self.thumbnails.release_pane(pane.id);
                pane.browser = pane.browser.empty_for_pane();
            }
        }
        self.save_workspace(cx);
        for pane in reloaded {
            self.with_pane(pane, |app| app.location_changed(None, window, cx));
        }
        cx.notify();
    }

    pub(in crate::app) fn current_location(&self) -> Option<&Location> {
        self.pane().navigation.location()
    }

    pub(in crate::app) fn location(&self) -> Option<&Path> {
        match self.current_location()? {
            Location::Directory { path } => Some(&path.0),
            Location::Recent
            | Location::Tag { .. }
            | Location::Trash
            | Location::TrashFolder { .. } => None,
        }
    }

    pub(in crate::app) fn location_appearance(
        &self,
        location: Option<&Location>,
        cx: &gpui_kit::App,
    ) -> (String, IconName) {
        match location {
            Some(Location::Directory { path }) => self.path_appearance(&path.0),
            Some(Location::Tag { id }) => (
                self.tags(cx)
                    .get(*id)
                    .map_or_else(|| tr!("tab.deleted_tag").into(), |tag| tag.name.clone()),
                IconName::Tag,
            ),
            Some(Location::Recent) => (tr!("sidebar.recent").into(), IconName::Clock),
            Some(Location::Trash) => (tr!("search.trash").into(), IconName::Trash),
            Some(Location::TrashFolder { relative, name, .. }) => (
                relative
                    .0
                    .file_name()
                    .map_or_else(|| name.clone(), |name| name.to_string_lossy().into_owned()),
                IconName::Folder,
            ),
            None => (tr!("sidebar.home").into(), IconName::House),
        }
    }

    pub(in crate::app) fn in_trash(&self) -> bool {
        matches!(
            self.current_location(),
            Some(Location::Trash | Location::TrashFolder { .. })
        )
    }

    pub(in crate::app) fn at_trash_root(&self) -> bool {
        self.current_location() == Some(&Location::Trash)
    }

    pub(in crate::app) fn parent_location(&self) -> Option<Location> {
        match self.current_location()? {
            Location::Directory { path } => Some(Location::directory(path.0.parent()?.to_owned())),
            Location::TrashFolder {
                root,
                relative,
                name,
            } => {
                Some(
                    relative
                        .0
                        .parent()
                        .map_or(Location::Trash, |parent| Location::TrashFolder {
                            root: root.clone(),
                            relative: settings::config::workspace::SavedPath(parent.to_owned()),
                            name: name.clone(),
                        }),
                )
            }
            _ => None,
        }
    }

    pub(in crate::app) fn navigate(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.visit(Location::directory(path), window, cx);
    }

    /// 打开条目所在目录并选中它；结果就在当前目录时也会退出搜索后再定位。
    pub(in crate::app) fn show_in_folder(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = path.parent().map(Path::to_owned) else {
            return;
        };
        if self.pane().locked {
            self.add_tab(super::TabSeed::revealing(parent, vec![path]), window, cx);
            return;
        }
        let hidden = super::is_hidden_name(&path);
        let location = Location::directory(parent);
        let same = self.current_location() == Some(&location);
        let pane = self.pane_mut();
        if hidden && !pane.browser.show_hidden {
            pane.navigation.show_hidden = true;
            pane.browser.set_hidden_visibility(true);
        }
        pane.navigation.initial_selection = vec![path];
        if same {
            self.location_changed(None, window, cx);
        } else {
            self.visit(location, window, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(in crate::app) fn visit(
        &mut self,
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_location() == Some(&location) {
            return;
        }
        if self.pane().locked {
            self.new_tab(Some(location), window, cx);
            return;
        }
        let previous = self.remember_history_position();
        let pane = self.pane_mut();
        pane.navigation.visit(location);
        self.finish_navigation(previous, None, window, cx);
    }

    pub(in crate::app) fn can_go_back(&self) -> bool {
        let pane = self.pane();
        pane.navigation.index > 0
    }

    pub(in crate::app) fn can_go_forward(&self) -> bool {
        let navigation = &self.pane().navigation;
        navigation.index + 1 < navigation.history.len()
    }

    pub(in crate::app) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_back() {
            if self.pane().locked {
                let nav = &self.pane().navigation;
                self.new_tab(
                    Some(nav.history[nav.index - 1].location.clone()),
                    window,
                    cx,
                );
                return;
            }
            let previous = self.remember_history_position();
            let pane = self.pane_mut();
            let navigation = &mut pane.navigation;
            navigation.index -= 1;
            let position = navigation.history[navigation.index].position.clone();
            self.finish_navigation(previous, position, window, cx);
        }
    }

    pub(in crate::app) fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_forward() {
            if self.pane().locked {
                let nav = &self.pane().navigation;
                self.new_tab(
                    Some(nav.history[nav.index + 1].location.clone()),
                    window,
                    cx,
                );
                return;
            }
            let previous = self.remember_history_position();
            let pane = self.pane_mut();
            let navigation = &mut pane.navigation;
            navigation.index += 1;
            let position = navigation.history[navigation.index].position.clone();
            self.finish_navigation(previous, position, window, cx);
        }
    }

    fn finish_navigation(
        &mut self,
        previous: Option<PathBuf>,
        position: Option<BrowsePosition>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.location_changed(position, window, cx);
        if let Some(path) = previous
            && let Some(parent) = self.location()
            && path.parent() == Some(parent)
        {
            self.pane_mut().browser.select_returned_folder(path);
        }
    }

    fn remember_history_position(&mut self) -> Option<PathBuf> {
        self.remember_directory_view();
        let pane = self.pane_mut();
        let position = pane.browser.history_position();
        let navigation = &mut pane.navigation;
        if let Some(entry) = navigation.history.get_mut(navigation.index) {
            entry.position = Some(position);
        }
        self.location().map(Path::to_owned)
    }

    pub(in crate::app) fn forget_tag(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forget_tab_locations(|location| *location == Location::Tag { id }, window, cx);
    }

    pub(in crate::app) fn forget_missing_tags(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.tag_state.clone();
        let Some(tags) = state.read(cx).loaded_tags() else {
            return;
        };
        let missing = self
            .tabs
            .iter()
            .flat_map(|tab| &tab.panes)
            .flat_map(|pane| &pane.navigation.history)
            .map(|entry| &entry.location)
            .filter_map(|location| match location {
                Location::Tag { id } if tags.get(*id).is_none() => Some(*id),
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>();
        if !missing.is_empty() {
            self.forget_tab_locations(
                |location| matches!(location, Location::Tag { id } if missing.contains(id)),
                window,
                cx,
            );
        }
    }

    fn forget_tab_locations(
        &mut self,
        removed: impl Fn(&Location) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = self.home().map(|path| Location::directory(path.to_owned()));
        let mut reload = Vec::new();
        for pane in self.tabs.iter_mut().flat_map(|tab| &mut tab.panes) {
            let navigation = &mut pane.navigation;
            if navigation.location().is_some_and(&removed) {
                self.thumbnails.release_pane(pane.id);
                navigation.browse_state = None;
                navigation.suspended = false;
                pane.browser = pane.browser.empty_for_pane();
                reload.push(pane.id);
            }
            let before = navigation.history[..navigation.index]
                .iter()
                .filter(|entry| !removed(&entry.location))
                .count();
            navigation.history.retain(|entry| !removed(&entry.location));
            if navigation.history.is_empty() {
                navigation
                    .history
                    .extend(home.clone().map(HistoryEntry::new));
            }
            navigation.index = before.min(navigation.history.len().saturating_sub(1));
        }
        for id in reload {
            self.with_pane(id, |app| app.location_changed(None, window, cx));
        }
        self.save_workspace(cx);
    }

    fn location_changed(
        &mut self,
        position: Option<BrowsePosition>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_browser_location(position.map(PaneBrowseState::from_position), window, cx);
        self.save_workspace(cx);
    }

    pub(super) fn change_browser_location(
        &mut self,
        saved: Option<PaneBrowseState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset_path_suggestions();
        if let Some(path) = self.location()
            && let Some((_, mode)) = self.directory_modes.iter().find(|(p, _)| p.0 == path)
        {
            self.set_view_mode(*mode, cx);
        }
        let directory = self.location().is_some();
        let pane = self.pane_mut();
        pane.navigation_revision += 1;
        pane.search_open = false;
        let search = saved.as_ref().map_or("", |state| state.search.as_str());
        let browser = &mut pane.browser;
        let mut options = saved
            .as_ref()
            .map_or(browser.search_options.clone(), |state| {
                state.search_options.clone()
            });
        if !directory || saved.is_none() {
            options.reset_mode();
        }
        for (field, value) in pane
            .filters
            .iter()
            .zip([&options.extensions, &options.excluded])
        {
            field.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
        }
        browser.set_search_pattern(search, options);
        pane.search.update(cx, |input, cx| {
            input.set_value(search, window, cx);
        });
        browser.pane_restore = saved;
        self.load_directory(window, cx);
        // 打开目录会清空旧选区，在此之后登记定位请求，后台标签页首次激活时也能生效。
        let pane = self.pane_mut();
        let paths = std::mem::take(&mut pane.navigation.initial_selection);
        if !paths.is_empty() {
            pane.browser.pending_selection = Some(PendingSelection::reveal(
                pane.browser.selection_revision,
                paths.into_iter().collect(),
            ));
            pane.browser.restore_snapshot_position();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Location, PaneNavigation, Path, Uuid};
    #[test]
    fn copying_a_tab_to_another_window_keeps_navigation_history() {
        let first = Location::directory("/home".into());
        let second = Location::Tag { id: Uuid::new_v4() };
        let mut navigation = PaneNavigation::new(Some(first.clone()));
        navigation.show_hidden = true;
        navigation.visit(second.clone());
        navigation.index = 0;
        navigation.history[0].position = Some(super::BrowsePosition::default());
        navigation.browse_state = Some(super::PaneBrowseState::from_position(
            super::BrowsePosition::default(),
        ));

        let mut copy = navigation.copy_for_window();

        assert!(copy.history[0].position.is_some());
        assert!(copy.browse_state.is_some());
        assert!(copy.show_hidden);
        copy.show_hidden = false;
        assert!(navigation.show_hidden);
        assert_eq!(copy.location(), Some(&first));
        assert_eq!(copy.history[1].location, second);
        copy.visit(Location::directory("/tmp".into()));
        assert_eq!(navigation.location(), Some(&first));
        assert_eq!(navigation.history[1].location, second);
    }

    #[test]
    fn an_unmounted_directory_is_replaced_without_losing_other_history() {
        let home = Location::directory("/home".into());
        let fallback = Location::directory("/home/user".into());
        let mut navigation = PaneNavigation::new(Some(home.clone()));
        navigation.visit(Location::directory("/mnt/disk".into()));
        navigation.visit(Location::directory("/mnt/disk/subdir".into()));
        let neighbour = Location::directory("/mnt/disk-backup".into());
        navigation.visit(neighbour.clone());
        navigation.index = 2;

        assert!(navigation.remove_mount_locations(Path::new("/mnt/disk"), Path::new("/home/user")));
        assert_eq!(navigation.location(), Some(&fallback));
        let locations: Vec<_> = navigation
            .history
            .iter()
            .map(|entry| &entry.location)
            .collect();
        assert_eq!(locations, vec![&home, &fallback, &neighbour]);
    }

    #[test]
    fn removing_an_older_mount_entry_keeps_the_current_location() {
        let mut navigation = PaneNavigation::new(Some(Location::directory("/mnt/disk".into())));
        let current = Location::directory("/tmp".into());
        navigation.visit(current.clone());

        assert!(!navigation.remove_mount_locations(Path::new("/mnt/disk"), Path::new("/home")));
        assert_eq!(navigation.location(), Some(&current));
        let locations: Vec<_> = navigation
            .history
            .iter()
            .map(|entry| &entry.location)
            .collect();
        assert_eq!(locations, vec![&current]);
    }

    #[test]
    fn visiting_after_back_replaces_only_that_tabs_forward_history() {
        let mut navigation = PaneNavigation::new(Some(Location::directory("/home".into())));
        let other = PaneNavigation::new(Some(Location::directory("/tmp".into())));
        navigation.visit(Location::directory("/home/old".into()));
        navigation.index = 0;
        let target = Location::Tag { id: Uuid::new_v4() };
        navigation.visit(target.clone());
        assert_eq!(navigation.history.len(), 2);
        assert_eq!(navigation.location(), Some(&target));
        assert_eq!(other.location(), Some(&Location::directory("/tmp".into())));
    }
}
