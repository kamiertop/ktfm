use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AppContext, Bounds, Context, Entity, FocusHandle, Focusable, Pixels, Point, ScrollHandle,
    Subscription, Window, point, px,
};
use sys::opener::{self, ApplicationChoice, OpenWithChoices};
use vfs::EntryKind;

use super::App;
mod view;

pub(super) struct OpenWith {
    path: PathBuf,
    is_directory: bool,
    focus: FocusHandle,
    choices: Option<OpenWithChoices>,
    search: Entity<InputState>,
    _search_events: Subscription,
    query: String,
    scroll: ScrollHandle,
    row_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    selected: Option<usize>,
    show_all: bool,
    opening: bool,
    error: Option<String>,
}

impl OpenWith {
    fn visible_applications(&self) -> impl Iterator<Item = (usize, &ApplicationChoice)> {
        self.choices
            .as_ref()
            .into_iter()
            .flat_map(|choices| matched_applications(choices, &self.query, self.show_all))
    }

    fn reset_results(&mut self) {
        let first = self.visible_applications().next().map(|(index, _)| index);
        self.selected = first;
        self.row_bounds.borrow_mut().clear();
        self.scroll.set_offset(Point::default());
    }

    fn select_application(&mut self, index: usize) -> bool {
        if self.opening
            || !self
                .visible_applications()
                .any(|(visible, _)| visible == index)
        {
            return false;
        }
        self.selected = Some(index);
        true
    }
}

fn matched_applications<'a>(
    choices: &'a OpenWithChoices,
    query: &'a str,
    show_all: bool,
) -> impl Iterator<Item = (usize, &'a ApplicationChoice)> {
    let applications = if show_all || !query.is_empty() {
        &choices.applications
    } else {
        &choices.applications[..choices.associated_count]
    };
    applications
        .iter()
        .enumerate()
        .filter(move |(_, app)| query.is_empty() || app.name.to_lowercase().contains(query))
}

impl App {
    pub(super) fn open_with_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane();
        let list_focused = pane
            .file_table
            .as_ref()
            .is_some_and(|table| table.read(cx).focus_handle(cx).contains_focused(window, cx));
        if !(self.focus.is_focused(window) || list_focused) || !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        let Some(entry) = pane.browser.single_selected_entry() else {
            return;
        };
        if matches!(entry.kind, EntryKind::File | EntryKind::Symlink)
            || (entry.kind == EntryKind::Directory && !self.in_trash())
        {
            self.choose_open_with(
                entry.path.clone(),
                entry.kind == EntryKind::Directory,
                window,
                cx,
            );
        }
    }

    pub(super) fn choose_open_with(
        &mut self,
        path: PathBuf,
        is_directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            return;
        }
        let focus = cx.focus_handle();
        let search = cx.new(|cx| crate::i18n::input("open_with.search_apps", window, cx));
        let search_events = cx.subscribe_in(&search, window, |app, input, event, _, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            if let Some(dialog) = app
                .open_with
                .as_mut()
                .filter(|dialog| dialog.search == *input)
            {
                dialog.query = input.read(cx).value().trim().to_lowercase();
                dialog.reset_results();
                cx.notify();
            }
        });
        search.update(cx, |search, cx| search.focus(window, cx));
        self.open_with = Some(OpenWith {
            path: path.clone(),
            is_directory,
            focus: focus.clone(),
            choices: None,
            search,
            _search_events: search_events,
            query: String::new(),
            scroll: ScrollHandle::default(),
            row_bounds: Rc::default(),
            selected: None,
            show_all: false,
            opening: false,
            error: None,
        });
        let query = cx.background_spawn(async move { opener::applications_for(&path) });
        cx.spawn(async move |owner, cx| {
            let result = query.await;
            let _ = owner.update(cx, |app, cx| {
                let Some(dialog) = app
                    .open_with
                    .as_mut()
                    .filter(|dialog| dialog.focus == focus)
                else {
                    return;
                };
                match result {
                    Ok(choices) => {
                        dialog.is_directory = choices.is_directory;
                        dialog.choices = Some(choices);
                        dialog.reset_results();
                    }
                    Err(error) => {
                        dialog.error = Some(tr!("open_with.could_not_find_apps", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn close_open_with(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn move_open_with_selection(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.open_with.as_mut().filter(|dialog| !dialog.opening) else {
            return;
        };
        let next = {
            let mut candidates = dialog
                .visible_applications()
                .map(|(index, _)| index)
                .filter(|&index| {
                    dialog.selected.is_none_or(|selected| {
                        if forward {
                            index > selected
                        } else {
                            index < selected
                        }
                    })
                });
            if forward {
                candidates.next()
            } else {
                candidates.last()
            }
        };
        let Some(next) = next else { return };
        dialog.selected = Some(next);
        if let Some(row) = dialog.row_bounds.borrow().get(&next).copied() {
            let viewport = dialog.scroll.bounds();
            let offset = dialog.scroll.offset();
            let top = row.top() + offset.y;
            let bottom = row.bottom() + offset.y;
            let delta = if top < viewport.top() {
                viewport.top() - top
            } else {
                (viewport.bottom() - bottom).min(px(0.))
            };
            dialog.scroll.set_offset(point(offset.x, offset.y + delta));
        }
        dialog
            .search
            .update(cx, |search, cx| search.focus(window, cx));
        cx.notify();
    }

    fn launch_open_with(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.open_with.as_mut().filter(|dialog| !dialog.opening) else {
            return;
        };
        let Some((_, application)) = dialog
            .visible_applications()
            .find(|(index, _)| Some(*index) == dialog.selected)
        else {
            return;
        };
        let focus = dialog.focus.clone();
        let path = dialog.path.clone();
        let id = application.id.clone();
        dialog.opening = true;
        dialog.error = None;
        let recent_path = path.clone();
        let launch = cx.background_spawn(async move { opener::open_with(&path, &id) });
        cx.spawn_in(window, async move |owner, cx| {
            let result = launch.await;
            let _ = owner.update_in(cx, |app, window, cx| {
                let Some(dialog) = app
                    .open_with
                    .as_mut()
                    .filter(|dialog| dialog.focus == focus)
                else {
                    return;
                };
                match result {
                    Ok(()) => {
                        if !app.in_trash() {
                            Self::remember_recent(recent_path, false, cx);
                        }
                        app.close_open_with(window, cx);
                    }
                    Err(error) => {
                        dialog.opening = false;
                        dialog.error = Some(tr!("file.could_not_open", error = error));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::{ApplicationChoice, OpenWithChoices, matched_applications};

    #[test]
    fn application_search_includes_other_apps_and_keeps_original_indices() {
        let choices = OpenWithChoices {
            is_directory: false,
            associated_count: 1,
            applications: ["Text Editor", "Firefox", "PDF Viewer"]
                .into_iter()
                .map(|name| ApplicationChoice {
                    id: name.into(),
                    name: name.into(),
                    is_default: name == "Text Editor",
                    icon_names: Vec::new(),
                    icon_file: None,
                })
                .collect(),
        };
        let indices = |query, show_all| {
            matched_applications(&choices, query, show_all)
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        assert_eq!(indices("", false), [0]);
        assert_eq!(indices("", true), [0, 1, 2]);
        assert_eq!(indices("fire", false), [1]);
        assert_eq!(indices("viewer", false), [2]);
        assert_eq!(indices("missing", true), Vec::<usize>::new());
    }
}
