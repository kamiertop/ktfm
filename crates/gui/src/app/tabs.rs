mod drag;
mod navigation;
mod session;
mod strip;

use gpui_kit::prelude::*;
use gpui_kit::{PromptButton, PromptLevel, Window};
use settings::config::tab::Location;
use uuid::Uuid;

use super::App;
use super::panes::{BrowserPane, PaneLayout};
use super::preferences::ActivePreferences;

pub(super) use drag::PageDrag;
pub(super) use navigation::PaneNavigation;
pub(super) use session::{TabSeed, restore_named_tabs, restore_tabs};

fn remaining_tab_index(active: usize, closed: usize, remaining: usize) -> usize {
    (active - usize::from(closed < active)).min(remaining - 1)
}

pub(super) struct BrowserTab {
    pub(super) pinned: bool,
    pub(super) id: Uuid,
    pub(super) panes: Vec<BrowserPane>,
    pub(super) active_pane: usize,
    pub(super) pane_layout: PaneLayout,
}

impl BrowserTab {
    pub(super) fn focused_pane(&self) -> &BrowserPane {
        &self.panes[self.active_pane]
    }

    fn location(&self) -> Option<&Location> {
        self.panes[0].navigation.location()
    }
}

impl App {
    pub(super) fn new_tab(
        &mut self,
        location: Option<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seed = TabSeed::new_in_view(location, self.pane());
        self.add_tab(seed, window, cx);
    }

    pub(super) fn tab(&self) -> &BrowserTab {
        &self.tabs[self.active_tab]
    }

    pub(super) fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.tabs.len();
        let index = (self.active_tab + if forward { 1 } else { len - 1 }) % len;
        self.switch_tab(index, window, cx);
    }

    fn add_tab(&mut self, seed: TabSeed, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() {
            return;
        }
        let tab = seed.build(window, cx);
        self.tabs.push(tab);
        self.switch_tab(self.tabs.len() - 1, window, cx);
    }

    fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index == self.active_tab || index >= self.tabs.len() || !self.pane_changes_allowed() {
            return;
        }
        self.suspend_active_tab(cx);
        self.active_tab = index;
        self.activate_tab(window, cx);
    }

    pub(super) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_changes_allowed()
            && let Some(seed) = self.closed_tabs.pop()
        {
            self.add_tab(seed, window, cx);
        }
    }

    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || self.tabs.len() == 1 || !self.pane_changes_allowed() {
            return;
        }
        if window.has_active_prompt() {
            return;
        }
        let tab = &self.tabs[index];
        if tab.pinned {
            self.show_file_operation_notice(tr!("tab.unpin_the_tab_first").into(), false, cx);
            return;
        }
        if !tab.panes.iter().any(|pane| pane.terminal.is_running(cx)) {
            self.close_confirmed_tab(index, window, cx);
            return;
        }
        let id = tab.id;
        let panes: Vec<_> = tab.panes.iter().map(|pane| pane.id).collect();
        let answer = window.prompt(
            PromptLevel::Warning,
            tr!("tab.close_tab_and_terminal"),
            Some(tr!("tab.closing_this_tab_may_interrupt_tasks")),
            &[
                PromptButton::cancel(tr!("task.cancel")),
                PromptButton::new(tr!("tab.close_tab_and_terminal_dialog")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |owner, cx| {
            if answer.await != Ok(1) {
                return;
            }
            let _ = owner.update_in(cx, |app, window, cx| {
                // 等待期间可能重排标签页或切换到具有相同标签 ID 的工作区。
                if app.tabs.len() > 1
                    && app.pane_changes_allowed()
                    && let Some(index) = app.tabs.iter().position(|tab| {
                        tab.id == id
                            && tab
                                .panes
                                .iter()
                                .map(|pane| pane.id)
                                .eq(panes.iter().copied())
                    })
                {
                    app.close_confirmed_tab(index, window, cx);
                }
            });
        })
        .detach();
    }

    fn close_confirmed_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed_tabs.len() >= 10 {
            self.closed_tabs.remove(0);
        }
        self.closed_tabs.push(self.tabs[index].copy_for_window());
        self.remove_tab(index, window, cx);
    }

    fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || self.tabs.len() == 1 || !self.pane_changes_allowed() {
            return;
        }
        let active = index == self.active_tab;
        let closed = self.tabs.remove(index);
        self.active_tab = remaining_tab_index(self.active_tab, index, self.tabs.len());
        for pane in closed.panes {
            self.thumbnails.release_pane(pane.id);
        }
        if active {
            self.activate_tab(window, cx);
        } else {
            self.tab_scroll.scroll_to_item(self.active_tab);
            self.save_workspace(cx);
        }
    }

    fn suspend_active_tab(&mut self, cx: &Context<Self>) {
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        for index in 0..self.tab().panes.len() {
            self.pane_target = index;
            let pane = &mut self.tabs[self.active_tab].panes[index];
            if pane.browser.can_suspend(remember) {
                pane.browser.suspend();
                pane.navigation.suspended = true;
            } else {
                self.remember_directory_view();
                let pane = &mut self.tabs[self.active_tab].panes[index];
                self.thumbnails.release_pane(pane.id);
                if remember {
                    pane.navigation.browse_state = Some(
                        pane.browser
                            .take_pane_browse_state(pane.browser.query.clone()),
                    );
                }
                pane.browser = pane.browser.empty_for_pane();
            }
        }
        self.pane_target = self.tab().active_pane;
    }

    pub(super) fn clear_saved_tab_states(&mut self) {
        for pane in self
            .tabs
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| *i != self.active_tab)
            .flat_map(|(_, tab)| &mut tab.panes)
        {
            pane.navigation.browse_state = None;
            pane.navigation.suspended = false;
            self.thumbnails.release_pane(pane.id);
            pane.browser = pane.browser.empty_for_pane();
        }
        for pane in &mut self.tabs[self.active_tab].panes {
            pane.browser.pane_restore = None;
            pane.browser.restore_row = None;
        }
    }

    pub(super) fn activate_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_scroll.scroll_to_item(self.active_tab);
        window.focus(&self.focus, cx);
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        for index in 0..self.tab().panes.len() {
            self.pane_target = index;
            let pane = &mut self.tabs[self.active_tab].panes[index];
            if std::mem::take(&mut pane.navigation.suspended) {
                pane.navigation_revision += 1;
                let dirty = pane
                    .browser
                    .resume(pane.browser.snapshot_revision, remember);
                self.reset_path_suggestions();
                if dirty {
                    self.defer_cached_refresh(cx);
                }
            } else {
                let saved = pane.navigation.browse_state.take();
                self.change_browser_location(saved, window, cx);
            }
        }
        self.pane_target = self.tab().active_pane;
        self.thumbnails.pump(&self.visible_thumbnail_panes(), cx);
        self.save_workspace(cx);
    }

    pub(super) fn open_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab(self.current_location().cloned(), window, cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn closing_tab_preserves_focus_or_selects_nearest_neighbour() {
        assert_eq!(super::remaining_tab_index(2, 0, 3), 1);
        assert_eq!(super::remaining_tab_index(1, 3, 3), 1);
        assert_eq!(super::remaining_tab_index(1, 1, 3), 1);
        assert_eq!(super::remaining_tab_index(3, 3, 3), 2);
    }
}
