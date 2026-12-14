use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AppContext, Bounds, ClickEvent, Div, Entity, MouseButton, MouseUpEvent, Pixels, Point, Render,
    SharedString, Stateful, Window, WindowId, anchored, div, point, px, rgb,
};
use settings::command::AppCommand;
use settings::config::tab::{GridSession, Location, PaneSession, Session, TabItem};
use settings::config::view::ViewMode;
use settings::config::workspace::Workspace;
use settings::tag::Tag;
use uuid::Uuid;

use super::App;
use super::browser::{BrowsePosition, Browser, TabBrowseState};
use super::embed_terminal::TabTerminal;
use super::preferences::ActivePreferences;
use super::workspace::WorkspaceWriter;
use crate::components::{title_icon_button, truncated_text, with_tooltip};

#[derive(Clone, Copy)]
pub(super) struct PageDrag {
    pub(super) pane: Uuid,
    pub(super) tab: Option<Uuid>,
}

pub(super) struct PageDragPreview {
    label: SharedString,
    source: WindowId,
}

fn outside_window(position: Point<Pixels>, window: &Window) -> bool {
    !(Bounds {
        origin: Point::default(),
        size: window.viewport_size(),
    })
    .contains(&position)
}

impl Render for PageDragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cursor = window.mouse_position();
        let outside = outside_window(cursor, window);
        if window.window_handle().window_id() != self.source {
            return div().into_any_element();
        }
        let position = if outside {
            cursor
        } else {
            cursor + point(px(12.), px(12.))
        };
        let theme = cx.theme();
        // 用窗口坐标定位预览，拖出时把提示留在靠近鼠标的窗口边缘。
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(12.))
            .child(
                div()
                    .max_w(px(240.))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if outside { theme.primary } else { theme.border })
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_md()
                    .text_sm()
                    .child(div().truncate().child(self.label.clone()))
                    .when(outside, |preview| {
                        preview.child(div().mt_1().font_semibold().child("松开以打开新窗口"))
                    }),
            )
            .into_any_element()
    }
}

impl App {
    pub(super) fn page_drag_preview(
        label: SharedString,
        cx: &Context<Self>,
    ) -> impl Fn(
        &PageDrag,
        Point<Pixels>,
        &mut Window,
        &mut gpui_kit::App,
    ) -> Entity<PageDragPreview>
    + use<> {
        let owner = cx.weak_entity();
        move |drag, _, window, cx| {
            let _ = owner.update(cx, |app, _| app.page_drag = Some(*drag));
            let source = window.window_handle().window_id();
            cx.new(|_| PageDragPreview {
                label: label.clone(),
                source,
            })
        }
    }

    pub(super) fn finish_page_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(drag) = self.page_drag.take() else {
            return;
        };
        if !cx.has_active_drag()
            || !self.pane_changes_allowed()
            || !outside_window(event.position, window)
        {
            return;
        }
        let Some(index) = self.pane_index(drag.pane) else {
            return;
        };
        let pane = &self.panes[index];
        let (tabs, active_tab) = if let Some(id) = drag.tab {
            let Some(tab) = pane.tabs.iter().find(|tab| tab.id == id) else {
                return;
            };
            (vec![tab.copy_for_window()], 0)
        } else {
            (
                pane.tabs.iter().map(BrowserTab::copy_for_window).collect(),
                pane.active_tab,
            )
        };
        self.open_tab_window(tabs, active_tab, Some((pane.view_mode, pane.zoom_step)), cx);
    }
}

/// 历史条目记录离开位置时的选区与滚动锚点。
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

pub(super) struct BrowserTab {
    pub(super) id: Uuid,
    pub(super) terminal: TabTerminal,
    pub(super) show_hidden: bool,
    browse_state: Option<TabBrowseState>,
    resident: Option<ResidentView>,
    history: Vec<HistoryEntry>,
    index: usize,
}

struct ResidentView {
    browser: Box<Browser>,
    search: String,
    mode: ViewMode,
    zoom_step: i8,
}

impl BrowserTab {
    pub(super) fn new(id: Uuid, location: Option<Location>) -> Self {
        Self {
            id,
            terminal: TabTerminal::default(),
            show_hidden: false,
            browse_state: None,
            resident: None,
            history: location.into_iter().map(HistoryEntry::new).collect(),
            index: 0,
        }
    }

    fn copy_for_window(&self) -> Self {
        let mut tab = Self::new(Uuid::new_v4(), None);
        tab.history = self
            .history
            .iter()
            .map(|entry| HistoryEntry::new(entry.location.clone()))
            .collect();
        tab.index = self.index;
        tab.show_hidden = self.show_hidden;
        tab
    }

    fn location(&self) -> Option<&Location> {
        self.history.get(self.index).map(|entry| &entry.location)
    }

    pub(super) fn resident_browser_mut(&mut self) -> Option<&mut Browser> {
        self.resident.as_mut().map(|view| view.browser.as_mut())
    }

    pub(super) fn release_resident_view(&mut self, remember: bool) {
        if let Some(mut view) = self.resident.take()
            && remember
        {
            self.browse_state = Some(view.browser.take_tab_browse_state(view.search));
        }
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
            self.resident = None;
        }
        current_removed
    }
}

pub(super) fn restore_tabs(
    workspace: &Workspace,
    tags: Option<&Tag>,
    home: Option<PathBuf>,
) -> (Vec<BrowserTab>, usize) {
    restore_tab_items(
        &workspace.session.tabs,
        workspace.session.active,
        tags,
        home,
    )
}

pub(super) fn restore_tab_items(
    items: &[TabItem],
    active: Option<Uuid>,
    tags: Option<&Tag>,
    home: Option<PathBuf>,
) -> (Vec<BrowserTab>, usize) {
    let mut tabs = Vec::new();
    for item in items {
        let valid = match &item.location {
            Location::Directory { path } => path.0.is_absolute(),
            Location::Tag { id } => tags.is_none_or(|tags| tags.get(*id).is_some()),
            Location::Recent => true,
            Location::Trash => cfg!(target_os = "linux"),
            Location::TrashFolder { root, relative, .. } => {
                cfg!(target_os = "linux") && root.0.is_absolute() && relative.0.is_relative()
            }
        };
        if valid && !tabs.iter().any(|tab: &BrowserTab| tab.id == item.id) {
            let mut tab = BrowserTab::new(item.id, Some(item.location.clone()));
            tab.show_hidden = item.show_hidden;
            tabs.push(tab);
        }
    }
    if tabs.is_empty() {
        tabs.push(BrowserTab::new(
            Uuid::new_v4(),
            home.map(Location::directory),
        ));
    }
    let active = tabs
        .iter()
        .position(|tab| Some(tab.id) == active)
        .unwrap_or(0);
    (tabs, active)
}

impl App {
    pub(super) fn leave_unmounted_volume(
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
        let mut session_changed = false;
        for pane in &mut self.panes {
            for (index, tab) in pane.tabs.iter_mut().enumerate() {
                if tab.remove_mount_locations(mountpoint, &destination) {
                    self.thumbnails.release_tab(tab.id);
                    session_changed = true;
                    if index == pane.active_tab {
                        reloaded.push(pane.id);
                    }
                }
            }
        }
        if reloaded.is_empty() && session_changed {
            self.save_workspace(cx);
        }
        for pane in reloaded {
            self.with_pane(pane, |app| app.location_changed(None, window, cx));
        }
        cx.notify();
    }

    pub(super) fn current_location(&self) -> Option<&Location> {
        self.panes[self.pane_target].tabs[self.panes[self.pane_target].active_tab].location()
    }

    pub(super) fn location(&self) -> Option<&Path> {
        match self.current_location()? {
            Location::Directory { path } => Some(&path.0),
            Location::Recent
            | Location::Tag { .. }
            | Location::Trash
            | Location::TrashFolder { .. } => None,
        }
    }

    pub(super) fn location_appearance(
        &self,
        location: Option<&Location>,
        cx: &gpui_kit::App,
    ) -> (String, IconName) {
        match location {
            Some(Location::Directory { path }) => self.path_appearance(&path.0),
            Some(Location::Tag { id }) => (
                self.tags(cx)
                    .get(*id)
                    .map_or_else(|| "已删除的标签".into(), |tag| tag.name.clone()),
                IconName::Tag,
            ),
            Some(Location::Recent) => ("最近访问".into(), IconName::Clock),
            Some(Location::Trash) => ("回收站".into(), IconName::Trash),
            Some(Location::TrashFolder { relative, name, .. }) => (
                relative
                    .0
                    .file_name()
                    .map_or_else(|| name.clone(), |name| name.to_string_lossy().into_owned()),
                IconName::Folder,
            ),
            None => ("主文件夹".into(), IconName::House),
        }
    }

    pub(super) fn in_trash(&self) -> bool {
        matches!(
            self.current_location(),
            Some(Location::Trash | Location::TrashFolder { .. })
        )
    }

    pub(super) fn at_trash_root(&self) -> bool {
        self.current_location() == Some(&Location::Trash)
    }

    pub(super) fn parent_location(&self) -> Option<Location> {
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

    pub(super) fn navigate(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.visit(Location::directory(path), window, cx);
    }

    pub(super) fn visit(
        &mut self,
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_location() == Some(&location) {
            return;
        }
        let previous = self.remember_history_position();
        let pane = &mut self.panes[self.pane_target];
        pane.tabs[pane.active_tab].visit(location);
        self.finish_navigation(previous, None, window, cx);
    }

    pub(super) fn can_go_back(&self) -> bool {
        let pane = &self.panes[self.pane_target];
        pane.tabs[pane.active_tab].index > 0
    }

    pub(super) fn can_go_forward(&self) -> bool {
        let tab = &self.panes[self.pane_target].tabs[self.panes[self.pane_target].active_tab];
        tab.index + 1 < tab.history.len()
    }

    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_back() {
            let previous = self.remember_history_position();
            let pane = &mut self.panes[self.pane_target];
            let tab = &mut pane.tabs[pane.active_tab];
            tab.index -= 1;
            let position = tab.history[tab.index].position.clone();
            self.finish_navigation(previous, position, window, cx);
        }
    }

    pub(super) fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_forward() {
            let previous = self.remember_history_position();
            let pane = &mut self.panes[self.pane_target];
            let tab = &mut pane.tabs[pane.active_tab];
            tab.index += 1;
            let position = tab.history[tab.index].position.clone();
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
            self.panes[self.pane_target]
                .browser
                .select_returned_folder(path);
        }
    }

    fn remember_history_position(&mut self) -> Option<PathBuf> {
        self.remember_directory_view();
        let pane = &mut self.panes[self.pane_target];
        let position = pane.browser.history_position();
        if let Some(tab) = pane.tabs.get_mut(pane.active_tab)
            && let Some(entry) = tab.history.get_mut(tab.index)
        {
            entry.position = Some(position);
        }
        self.location().map(Path::to_owned)
    }

    pub(super) fn new_tab(
        &mut self,
        location: Option<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suspend_active_tab(cx);
        self.panes[self.pane_target]
            .tabs
            .push(BrowserTab::new(Uuid::new_v4(), location));
        self.panes[self.pane_target].active_tab = self.panes[self.pane_target].tabs.len() - 1;
        window.focus(&self.focus, cx);
        self.activate_tab(window, cx);
    }

    fn select_tab_pane(&mut self, pane_id: Uuid, tab_id: Uuid) -> Option<(usize, bool)> {
        if !self.pane_changes_allowed() {
            return None;
        }
        let pane_index = self.pane_index(pane_id)?;
        let index = self.panes[pane_index]
            .tabs
            .iter()
            .position(|tab| tab.id == tab_id)?;
        let pane_changed = pane_index != self.active_pane;
        if pane_changed {
            self.select_pane(pane_index);
        }
        Some((index, pane_changed))
    }

    fn switch_tab(
        &mut self,
        pane_id: Uuid,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started =
            tracing::enabled!(target: "ktfm_perf", tracing::Level::DEBUG).then(Instant::now);
        let Some((index, pane_changed)) = self.select_tab_pane(pane_id, tab_id) else {
            return;
        };
        window.focus(&self.focus, cx);
        if index != self.panes[self.pane_target].active_tab {
            self.suspend_active_tab(cx);
            self.panes[self.pane_target].active_tab = index;
            self.activate_tab(window, cx);
        } else if pane_changed {
            self.save_workspace(cx);
        }
        if let Some(started) = started
            && let Some(pane_index) = self.pane_index(pane_id)
        {
            let revision = self.panes[pane_index].navigation_revision;
            tracing::debug!(
                target: "ktfm_perf",
                elapsed_ms = started.elapsed().as_millis(),
                "标签页切换处理完成"
            );
            let owner = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                if let Some(app) = owner.upgrade() {
                    let pane = app.read(cx).pane();
                    if pane.id == pane_id && pane.navigation_revision == revision {
                        tracing::debug!(
                            target: "ktfm_perf",
                            elapsed_ms = started.elapsed().as_millis(),
                            "标签页切换后的下一帧开始"
                        );
                    }
                }
            });
        }
    }

    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.panes[self.pane_target].tabs.len() {
            return;
        }
        if self.panes[self.pane_target].tabs.len() == 1 {
            self.close_empty_pane(window, cx);
            return;
        }
        let closed = self.panes[self.pane_target].tabs.remove(index);
        self.thumbnails.release_tab(closed.id);
        match index.cmp(&self.panes[self.pane_target].active_tab) {
            std::cmp::Ordering::Equal => {
                self.panes[self.pane_target].active_tab =
                    index.min(self.panes[self.pane_target].tabs.len() - 1);
                window.focus(&self.focus, cx);
                self.activate_tab(window, cx);
                return;
            }
            std::cmp::Ordering::Less => self.panes[self.pane_target].active_tab -= 1,
            std::cmp::Ordering::Greater => {}
        }
        self.save_workspace(cx);
    }

    pub(super) fn forget_tag(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_tab_locations(|location| *location == Location::Tag { id }, window, cx);
    }

    pub(super) fn forget_missing_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.tag_state.clone();
        let Some(tags) = state.read(cx).loaded_tags() else {
            return;
        };
        let missing = self.panes[self.pane_target]
            .tabs
            .iter()
            .flat_map(|tab| &tab.history)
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
        let was_active = self.current_location().is_some_and(&removed);
        let home = self.home().map(|path| Location::directory(path.to_owned()));
        for tab in &mut self.panes[self.pane_target].tabs {
            if tab.location().is_some_and(&removed) {
                self.thumbnails.release_tab(tab.id);
                tab.browse_state = None;
                tab.resident = None;
            }
            let before = tab.history[..tab.index]
                .iter()
                .filter(|entry| !removed(&entry.location))
                .count();
            tab.history.retain(|entry| !removed(&entry.location));
            if tab.history.is_empty() {
                tab.history.extend(home.clone().map(HistoryEntry::new));
            }
            tab.index = before.min(tab.history.len().saturating_sub(1));
        }
        if was_active {
            self.location_changed(None, window, cx);
        } else {
            self.save_workspace(cx);
        }
    }

    pub(super) fn remember_active_tab(&mut self, cx: &Context<Self>) {
        self.remember_directory_view();
        if cx.global::<ActivePreferences>().0.view.remember_tab_state {
            let search = self.pane().browser.query.clone();
            let pane = &mut self.panes[self.pane_target];
            pane.tabs[pane.active_tab].browse_state =
                Some(pane.browser.take_tab_browse_state(search));
        }
    }

    fn suspend_active_tab(&mut self, cx: &Context<Self>) {
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        let pane = &mut self.panes[self.pane_target];
        if !pane.browser.can_suspend(remember) {
            self.thumbnails.release_tab(pane.active_tab_id());
            self.remember_active_tab(cx);
            return;
        }
        pane.browser.suspend();
        let previous_query = pane.browser.query.clone();
        let next = pane.browser.empty_for_tab();
        let tab = &mut pane.tabs[pane.active_tab];
        tab.browse_state = None;
        tab.resident = Some(ResidentView {
            browser: Box::new(std::mem::replace(&mut pane.browser, next)),
            search: if remember {
                previous_query
            } else {
                String::new()
            },
            mode: pane.view_mode,
            zoom_step: pane.zoom_step,
        });
    }

    pub(super) fn clear_saved_tab_states(&mut self) {
        for pane in &mut self.panes {
            for tab in &mut pane.tabs {
                tab.browse_state = None;
                if tab.resident.take().is_some() {
                    self.thumbnails.release_tab(tab.id);
                }
            }
            pane.browser.tab_restore = None;
            pane.browser.restore_row = None;
        }
    }

    fn activate_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        let pane = &mut self.panes[self.pane_target];
        pane.search_open = false;
        let tab = &mut pane.tabs[pane.active_tab];
        if let Some(mut view) = tab.resident.take() {
            if !remember {
                let mut options = pane.browser.search_options;
                options.reset_mode();
                view.browser.set_search_pattern("", options);
            }
            let dirty = view
                .browser
                .resume(pane.browser.snapshot_revision, remember);
            pane.browser = *view.browser;
            pane.view_mode = view.mode;
            pane.zoom_step = view.zoom_step;
            pane.navigation_revision += 1;
            if pane.search.read(cx).value().as_ref() != view.search {
                pane.search
                    .update(cx, |input, cx| input.set_value(view.search, window, cx));
            }
            self.reset_path_suggestions();
            self.thumbnails.pump(&self.visible_thumbnail_tabs(), cx);
            tracing::debug!(target: "ktfm_perf", dirty, "切换到保留的标签页视图");
            if dirty {
                self.defer_cached_refresh(cx);
            }
            self.save_workspace(cx);
            return;
        }
        pane.browser.set_hidden_visibility(tab.show_hidden);
        let saved = tab.browse_state.take();
        self.change_browser_location(saved, window, cx);
    }

    fn location_changed(
        &mut self,
        position: Option<BrowsePosition>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_browser_location(position.map(TabBrowseState::from_position), window, cx);
    }

    fn change_browser_location(
        &mut self,
        saved: Option<TabBrowseState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset_path_suggestions();
        let directory = self.location().is_some();
        let pane = &mut self.panes[self.pane_target];
        pane.navigation_revision += 1;
        pane.search_open = false;
        let search = saved.as_ref().map_or("", |state| state.search.as_str());
        let browser = &mut pane.browser;
        let mut options = saved
            .as_ref()
            .map_or(browser.search_options, |state| state.search_options);
        if !directory || search.is_empty() {
            options.reset_mode();
        }
        browser.set_search_pattern(search, options);
        pane.search.update(cx, |input, cx| {
            input.set_value(search, window, cx);
        });
        browser.tab_restore = saved;
        self.load_directory(window, cx);
        self.save_workspace(cx);
    }

    pub(super) fn save_workspace(&mut self, cx: &mut Context<Self>) {
        // 只有主窗口的标签页写入会话。
        if self.persist_session && self.workspace_writable {
            let snapshot = |pane: &super::panes::BrowserPane| PaneSession {
                tabs: pane
                    .tabs
                    .iter()
                    .filter_map(|tab| {
                        Some(TabItem {
                            id: tab.id,
                            show_hidden: tab.show_hidden,
                            location: tab.location()?.clone(),
                        })
                    })
                    .collect(),
                active: Some(pane.tabs[pane.active_tab].id),
                view_mode: Some(pane.view_mode),
                zoom_step: pane.zoom_step,
            };
            let mut panes = self.ordered_panes().map(snapshot);
            let first = panes.next().expect("主窗格存在");
            let session = Session {
                tabs: first.tabs,
                active: first.active,
                view_mode: first.view_mode,
                zoom_step: first.zoom_step,
                fine_zoom_steps: true,
                split: None,
                grid: (self.panes.len() > 1).then(|| GridSession {
                    columns: self.pane_layout.columns.clone(),
                    panes: panes.collect(),
                    active_index: self.active_pane,
                }),
            };
            cx.global::<WorkspaceWriter>()
                .clone()
                .save_session(session, cx);
        }
        cx.notify();
    }

    pub(super) fn open_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab(self.current_location().cloned(), window, cx);
    }

    pub(super) fn show_tab_bar(&self) -> bool {
        self.panes[self.pane_target].tabs.len() > 1
    }

    pub(super) fn new_tab_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let keys = cx
            .global::<ActivePreferences>()
            .0
            .shortcuts
            .new_tab
            .as_slice();
        let label = super::keymap::shortcut_tooltip("新建标签页", keys);
        with_tooltip(
            title_icon_button("new-tab", IconName::Plus, "新建标签页")
                .on_click(cx.listener(|this, _, window, cx| this.open_new_tab(window, cx))),
            label,
        )
    }

    pub(super) fn tab_bar(&self, width: Pixels, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let (foreground, muted) = (theme.foreground, theme.muted_foreground);
        let divider = muted.opacity(0.45);
        let pane = &self.panes[self.pane_target];
        let pane_id = pane.id;
        let pane_is_active = self.pane_target == self.active_pane;
        // 每个标签的近似宽度只用于决定是否显示图标和关闭按钮。
        #[allow(clippy::cast_precision_loss)]
        let share = width / pane.tabs.len() as f32;
        let show_icon = share >= px(68.);
        let show_close = share >= px(116.);
        let active_text = rgb(if theme.mode.is_dark() {
            0xe0c5f5
        } else {
            0x65417c
        });
        let active_background = active_text.opacity(if theme.mode.is_dark() { 0.32 } else { 0.23 });
        h_flex()
            .id("browser-tabs")
            .flex_shrink_0()
            .min_w_0()
            .pb_1()
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(index) = this.pane_index(pane_id) {
                    this.focus_pane(index, window, cx);
                }
            }))
            .children(pane.tabs.iter().enumerate().map(|(index, tab)| {
                let (name, icon) = self.location_appearance(tab.location(), cx);
                let tooltip: SharedString = match tab.location() {
                    Some(Location::Directory { path }) => {
                        path.0.to_string_lossy().into_owned().into()
                    }
                    _ => name.clone().into(),
                };
                let selected = index == pane.active_tab;
                let highlighted = pane_is_active && selected;
                let next_highlighted = pane_is_active && index + 1 == pane.active_tab;
                let show_divider = index + 1 < pane.tabs.len() && !highlighted && !next_highlighted;
                let id = tab.id;
                h_flex()
                    .id(SharedString::from(id.to_string()))
                    .relative()
                    .h_7()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_color(if selected { foreground } else { muted })
                    .when(!highlighted, |tab| {
                        tab.hover(|style| style.text_color(foreground))
                    })
                    .when(highlighted, |tab| {
                        tab.bg(active_background)
                            .text_color(active_text)
                            .font_semibold()
                    })
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            match cx
                                .global::<ActivePreferences>()
                                .0
                                .actions
                                .middle_click_tab
                                .to_command()
                            {
                                Some(AppCommand::CloseCurrentTab) => {
                                    this.close_tab(index, window, cx)
                                }
                                Some(AppCommand::DuplicateCurrentTab) => {
                                    if let Some(tab) = this.panes[this.pane_target].tabs.get(index)
                                    {
                                        this.new_tab(tab.location().cloned(), window, cx);
                                    }
                                }
                                _ => {}
                            }
                        }),
                    )
                    .when(show_divider, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .right_0()
                                .top(px(6.))
                                .bottom(px(6.))
                                .w(px(1.))
                                .bg(divider),
                        )
                    })
                    .child(
                        h_flex()
                            .id("select-tab")
                            .size_full()
                            .min_w_0()
                            .justify_center()
                            .px(if show_close { px(38.) } else { px(7.) })
                            .gap_1p5()
                            .cursor_pointer()
                            .on_drag(
                                PageDrag {
                                    pane: pane_id,
                                    tab: Some(id),
                                },
                                Self::page_drag_preview(name.clone().into(), cx),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.switch_tab(pane_id, id, window, cx);
                                }),
                            )
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                if matches!(event, ClickEvent::Keyboard(_) | ClickEvent::Touch(_)) {
                                    this.switch_tab(pane_id, id, window, cx);
                                }
                            }))
                            .when(show_icon, |label| {
                                label.child(Icon::new(icon).size(px(15.)).flex_shrink_0())
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(truncated_text(name.into(), tooltip)),
                            ),
                    )
                    .when(show_close, |tab| {
                        tab.child(
                            h_flex()
                                .id("close-tab")
                                .occlude()
                                .absolute()
                                .right(px(15.))
                                .top(px(3.))
                                .size(px(22.))
                                .justify_center()
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |style| {
                                    style.bg(active_text.opacity(0.13)).text_color(active_text)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if let Some((index, pane_changed)) =
                                        this.select_tab_pane(pane_id, id)
                                    {
                                        if pane_changed {
                                            window.focus(&this.focus, cx);
                                        }
                                        this.close_tab(index, window, cx);
                                    }
                                }))
                                .child(Icon::new(IconName::X).size(px(14.))),
                        )
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserTab, Location, TabItem, Tag, Uuid, Workspace, restore_tabs};
    use std::path::Path;

    #[test]
    fn copying_a_tab_to_another_window_keeps_navigation_history() {
        let first = Location::directory("/home".into());
        let second = Location::Tag { id: Uuid::new_v4() };
        let mut tab = BrowserTab::new(Uuid::new_v4(), Some(first.clone()));
        tab.show_hidden = true;
        tab.visit(second.clone());
        tab.index = 0;

        let mut copy = tab.copy_for_window();
        assert_ne!(copy.id, tab.id);
        assert!(copy.show_hidden);
        copy.show_hidden = false;
        assert!(tab.show_hidden);
        assert_eq!(copy.location(), Some(&first));
        assert_eq!(copy.history[1].location, second);
        copy.visit(Location::directory("/tmp".into()));
        assert_eq!(tab.location(), Some(&first));
        assert_eq!(tab.history[1].location, second);
    }

    #[test]
    fn an_unmounted_directory_is_replaced_without_losing_other_history() {
        let home = Location::directory("/home".into());
        let fallback = Location::directory("/home/user".into());
        let mut tab = BrowserTab::new(Uuid::new_v4(), Some(home.clone()));
        tab.visit(Location::directory("/mnt/disk".into()));
        tab.visit(Location::directory("/mnt/disk/subdir".into()));
        let neighbour = Location::directory("/mnt/disk-backup".into());
        tab.visit(neighbour.clone());
        tab.index = 2;

        assert!(tab.remove_mount_locations(Path::new("/mnt/disk"), Path::new("/home/user")));
        assert_eq!(tab.location(), Some(&fallback));
        let locations: Vec<_> = tab.history.iter().map(|entry| &entry.location).collect();
        assert_eq!(locations, vec![&home, &fallback, &neighbour]);
    }

    #[test]
    fn removing_an_older_mount_entry_keeps_the_current_location() {
        let mut tab = BrowserTab::new(
            Uuid::new_v4(),
            Some(Location::directory("/mnt/disk".into())),
        );
        let current = Location::directory("/tmp".into());
        tab.visit(current.clone());

        assert!(!tab.remove_mount_locations(Path::new("/mnt/disk"), Path::new("/home")));
        assert_eq!(tab.location(), Some(&current));
        let locations: Vec<_> = tab.history.iter().map(|entry| &entry.location).collect();
        assert_eq!(locations, vec![&current]);
    }

    #[test]
    fn restores_valid_tabs_and_falls_back_when_the_active_tag_is_missing() {
        let valid = TabItem {
            show_hidden: true,
            id: Uuid::new_v4(),
            location: Location::directory("/home".into()),
        };
        let missing = TabItem {
            show_hidden: false,
            id: Uuid::new_v4(),
            location: Location::Tag { id: Uuid::new_v4() },
        };
        let mut workspace = Workspace::default();
        workspace.session.active = Some(missing.id);
        workspace.session.tabs = vec![missing, valid.clone(), valid.clone()];
        let (tabs, active) = restore_tabs(&workspace, Some(&Tag::default()), Some("/".into()));
        assert_eq!(active, 0);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[active].location(), Some(&valid.location));
        assert!(tabs[active].show_hidden);
    }

    #[test]
    fn visiting_after_back_replaces_only_that_tabs_forward_history() {
        let mut tab = BrowserTab::new(Uuid::new_v4(), Some(Location::directory("/home".into())));
        let other = BrowserTab::new(Uuid::new_v4(), Some(Location::directory("/tmp".into())));
        tab.visit(Location::directory("/home/old".into()));
        tab.index = 0;
        let target = Location::Tag { id: Uuid::new_v4() };
        tab.visit(target.clone());
        assert_eq!(tab.history.len(), 2);
        assert_eq!(tab.location(), Some(&target));
        assert_eq!(other.location(), Some(&Location::directory("/tmp".into())));
    }
}
