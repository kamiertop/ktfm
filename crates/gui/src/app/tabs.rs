use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use settings::command::AppCommand;
use settings::config::tab::{GridSession, Location, PaneSession, Session, TabItem};
use settings::config::workspace::Workspace;
use settings::tag::Tag;
use uuid::Uuid;

use super::App;
use super::browser::{ScrollAnchor, TabBrowseState};
use super::preferences::ActivePreferences;
use super::workspace::WorkspaceWriter;
use crate::components::{icon_button, truncated_text, with_tooltip};

const TAB_BAR_PADDING: Pixels = px(8.);
const TAB_OUTLINE_WIDTH: Pixels = px(1.5);

/// 历史条目：位置 + 离开该位置时的滚动锚点，返回时恢复。
struct HistoryEntry {
    location: Location,
    scroll: Option<ScrollAnchor>,
}

impl HistoryEntry {
    fn new(location: Location) -> Self {
        Self {
            location,
            scroll: None,
        }
    }
}

pub(super) struct BrowserTab {
    pub(super) id: Uuid,
    pub(super) terminal: super::embed_terminal::TabTerminal,
    browse_state: Option<TabBrowseState>,
    history: Vec<HistoryEntry>,
    index: usize,
}

impl BrowserTab {
    pub(super) fn new(id: Uuid, location: Option<Location>) -> Self {
        Self {
            id,
            terminal: Default::default(),
            browse_state: None,
            history: location.into_iter().map(HistoryEntry::new).collect(),
            index: 0,
        }
    }

    fn location(&self) -> Option<&Location> {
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
        };
        if valid && !tabs.iter().any(|tab: &BrowserTab| tab.id == item.id) {
            tabs.push(BrowserTab::new(item.id, Some(item.location.clone())));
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
            Location::Tag { .. } => None,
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
            None => ("主文件夹".into(), IconName::House),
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
        self.remember_history_scroll();
        let pane = &mut self.panes[self.pane_target];
        pane.tabs[pane.active_tab].visit(location);
        self.location_changed(None, window, cx);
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
            self.remember_history_scroll();
            let pane = &mut self.panes[self.pane_target];
            let tab = &mut pane.tabs[pane.active_tab];
            tab.index -= 1;
            let scroll = tab.history[tab.index].scroll.clone();
            self.location_changed(scroll, window, cx);
        }
    }

    pub(super) fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_forward() {
            self.remember_history_scroll();
            let pane = &mut self.panes[self.pane_target];
            let tab = &mut pane.tabs[pane.active_tab];
            tab.index += 1;
            let scroll = tab.history[tab.index].scroll.clone();
            self.location_changed(scroll, window, cx);
        }
    }

    /// 离开当前位置前，把滚动锚点存进对应的历史条目。
    fn remember_history_scroll(&mut self) {
        let pane = &mut self.panes[self.pane_target];
        let anchor = pane.browser.scroll_anchor();
        if let Some(tab) = pane.tabs.get_mut(pane.active_tab)
            && let Some(entry) = tab.history.get_mut(tab.index)
        {
            entry.scroll = anchor;
        }
    }

    pub(super) fn new_tab(
        &mut self,
        location: Option<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember_active_tab(cx);
        self.panes[self.pane_target]
            .tabs
            .push(BrowserTab::new(Uuid::new_v4(), location));
        self.panes[self.pane_target].active_tab = self.panes[self.pane_target].tabs.len() - 1;
        window.focus(&self.focus, cx);
        self.activate_tab(window, cx);
    }

    fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.panes[self.pane_target].tabs.len() {
            return;
        }
        window.focus(&self.focus, cx);
        if index != self.panes[self.pane_target].active_tab {
            self.remember_active_tab(cx);
            self.panes[self.pane_target].active_tab = index;
            self.activate_tab(window, cx);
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
        self.panes[self.pane_target].tabs.remove(index);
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
                tab.browse_state = None;
            }
            let before = tab.history[..tab.index]
                .iter()
                .filter(|entry| !removed(&entry.location))
                .count();
            tab.history.retain(|entry| !removed(&entry.location));
            if tab.history.is_empty() {
                tab.history
                    .extend(home.clone().map(|location| HistoryEntry {
                        location,
                        scroll: None,
                    }));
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
        if cx.global::<ActivePreferences>().0.view.remember_tab_state {
            let search = self.panes[self.pane_target]
                .search
                .read(cx)
                .value()
                .to_string();
            let pane = &mut self.panes[self.pane_target];
            pane.tabs[pane.active_tab].browse_state =
                Some(pane.browser.take_tab_browse_state(search));
        }
    }

    pub(super) fn clear_saved_tab_states(&mut self) {
        for pane in &mut self.panes {
            for tab in &mut pane.tabs {
                tab.browse_state = None;
            }
            pane.browser.tab_restore = None;
            pane.browser.restore_row = None;
        }
    }

    fn activate_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = &mut self.panes[self.pane_target];
        let saved = pane.tabs[pane.active_tab].browse_state.take();
        self.change_browser_location(saved, None, window, cx);
    }

    fn location_changed(
        &mut self,
        scroll: Option<ScrollAnchor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_browser_location(None, scroll, window, cx);
    }

    fn change_browser_location(
        &mut self,
        saved: Option<TabBrowseState>,
        scroll: Option<ScrollAnchor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_path_editor(window, cx);
        self.panes[self.pane_target].navigation_revision += 1;
        let search = saved.as_ref().map_or("", |state| state.search.as_str());
        let browser = &mut self.panes[self.pane_target].browser;
        let options = saved
            .as_ref()
            .map_or(browser.search_options, |state| state.search_options);
        browser.set_search_pattern(search, options);
        self.panes[self.pane_target].search.update(cx, |input, cx| {
            input.set_value(search, window, cx);
        });
        self.panes[self.pane_target].browser.tab_restore = match (saved, scroll) {
            // 标签页切换的完整状态优先；历史导航只恢复滚动位置。
            (Some(mut state), scroll) => {
                state.position.scroll = state.position.scroll.or(scroll);
                Some(state)
            }
            (None, Some(scroll)) => Some(TabBrowseState::from_scroll(scroll)),
            (None, None) => None,
        };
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
        let label: SharedString = format!(
            "新建标签页 ({})",
            cx.global::<ActivePreferences>().0.shortcuts.new_tab
        )
        .into();
        with_tooltip(
            icon_button("new-tab", IconName::Plus, "新建标签页")
                .on_click(cx.listener(|this, _, window, cx| this.open_new_tab(window, cx))),
            label,
        )
    }

    pub(super) fn tab_bar(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (foreground, muted) = (theme.foreground, theme.muted_foreground);
        let outline = rgb(if theme.mode.is_dark() {
            0x94839e
        } else {
            0xa391af
        });
        let available = width - TAB_BAR_PADDING * 2.;
        let share = available.max(px(0.)) / self.panes[self.pane_target].tabs.len() as f32;
        let show_icon = share >= px(68.);
        let show_close = share >= px(116.);
        let divider = rgb(if theme.mode.is_dark() {
            0x74697e
        } else {
            0xb2a6ba
        })
        .into();
        let active_text = rgb(if theme.mode.is_dark() {
            0xe0c5f5
        } else {
            0x65417c
        });
        h_flex()
            .id("browser-tabs")
            .relative()
            .flex_shrink_0()
            .min_w_0()
            .px(TAB_BAR_PADDING)
            .overflow_hidden()
            .child(tab_outline(
                self.panes[self.pane_target].active_tab,
                self.panes[self.pane_target].tabs.len(),
                outline,
                divider,
            ))
            .children(
                self.panes[self.pane_target]
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        let (name, icon) = self.location_appearance(tab.location(), cx);
                        let tooltip: SharedString = match tab.location() {
                            Some(Location::Directory { path }) => {
                                path.0.to_string_lossy().into_owned().into()
                            }
                            _ => name.clone().into(),
                        };
                        let selected = index == self.panes[self.pane_target].active_tab;
                        let id = tab.id;
                        h_flex()
                            .id(SharedString::from(id.to_string()))
                            .relative()
                            .h_9()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_color(if selected { foreground } else { muted })
                            .when(!selected, |tab| {
                                tab.hover(|style| style.text_color(foreground).font_semibold())
                            })
                            .when(selected, |tab| tab.text_color(active_text).font_semibold())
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
                                            if let Some(tab) =
                                                this.panes[this.pane_target].tabs.get(index)
                                            {
                                                this.new_tab(tab.location().cloned(), window, cx);
                                            }
                                        }
                                        _ => {}
                                    }
                                }),
                            )
                            .child(
                                h_flex()
                                    .id("select-tab")
                                    .size_full()
                                    .min_w_0()
                                    .justify_center()
                                    .px(if show_close { px(38.) } else { px(7.) })
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.switch_tab(index, window, cx);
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
                                        .absolute()
                                        .right(px(15.))
                                        .top(px(7.))
                                        .size(px(22.))
                                        .justify_center()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(move |style| {
                                            style
                                                .bg(active_text.opacity(0.13))
                                                .text_color(active_text)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.close_tab(index, window, cx);
                                        }))
                                        .child(Icon::new(IconName::X).size(px(14.))),
                                )
                            })
                    }),
            )
    }
}

fn tab_outline(active: usize, count: usize, outline: Rgba, divider: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let width = bounds.size.width;
            let share = (width - TAB_BAR_PADDING * 2.) / count as f32;
            if share <= px(0.) {
                return;
            }
            let left = TAB_BAR_PADDING + share * active as f32;
            let right = left + share;
            let top = px(1.); // 距离顶部 1px，避免与标题栏边框重叠
            let bottom = bounds.size.height - TAB_OUTLINE_WIDTH / 2.;
            let radius = px(9.).min(share / 4.).min((bottom - top) / 2.);
            let radii = point(radius, radius);
            let at = |x, y| bounds.origin + point(x, y);

            let mut path = PathBuilder::stroke(TAB_OUTLINE_WIDTH);
            if active == 0 {
                path.move_to(at(px(0.), top));
            } else {
                path.move_to(at(px(0.), bottom));
                path.line_to(at(left, bottom));
                path.arc_to(
                    radii,
                    px(0.),
                    false,
                    false,
                    at(left + radius, bottom - radius),
                );
                path.line_to(at(left + radius, top + radius));
                path.arc_to(radii, px(0.), false, true, at(left + radius * 2., top));
            }

            if active + 1 == count {
                path.line_to(at(width, top));
            } else {
                path.line_to(at(right - radius * 2., top));
                path.arc_to(radii, px(0.), false, true, at(right - radius, top + radius));
                path.line_to(at(right - radius, bottom - radius));
                path.arc_to(radii, px(0.), false, false, at(right, bottom));
                path.line_to(at(width, bottom));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, outline);
            }

            let middle = bounds.size.height / 2.;
            let mut separators = PathBuilder::stroke(px(1.));
            for boundary in 1..count {
                if boundary != active && boundary != active + 1 {
                    let x = TAB_BAR_PADDING + share * boundary as f32;
                    separators.move_to(at(x, middle - px(9.)));
                    separators.line_to(at(x, middle + px(9.)));
                }
            }
            if let Ok(path) = separators.build() {
                window.paint_path(path, divider);
            }
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::{BrowserTab, Location, TabItem, Tag, Uuid, Workspace, restore_tabs};
    use std::path::Path;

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
            id: Uuid::new_v4(),
            location: Location::directory("/home".into()),
        };
        let missing = TabItem {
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
