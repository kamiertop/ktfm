mod locate;
mod tools;
use super::{
    App,
    file_area::task::task_label,
    keymap::{
        CancelWorkspace, NextCommand, Palette as PaletteAction, PreviousCommand, SHORTCUTS,
        ShortcutGroup, ShortcutScope,
    },
    preferences::{ActivePreferences, binding_caps, key_hint},
};
use crate::components::popup_surface;
use daemon::{
    files::TransferMode,
    job::{FileJob, JobResult},
};
use gpui_kit::assets::IconName;
use gpui_kit::{
    Entity, Point, ScrollHandle, Subscription, Window,
    component::{
        ActiveTheme, Icon, h_flex,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement as _,
        v_flex,
    },
    div,
    prelude::*,
    px, relative, rgba,
};
use settings::config::tab::Location;
use std::path::{Path, PathBuf};
use tools::Tool;
use uuid::Uuid;

pub(super) struct Record {
    text: String,
    retry: Option<(PathBuf, Vec<PathBuf>)>,
}
#[derive(Clone)]
enum Command {
    Action(usize),
    Script(Uuid, PathBuf),
    History,
    PreviewArchive(PathBuf),
    Tool(Tool),
    Retry(PathBuf, Vec<PathBuf>),
    Transfer(TransferMode, PathBuf),
    More,
    Detail,
}
pub(super) struct Palette {
    input: Entity<InputState>,
    _events: Subscription,
    selected: usize,
    scroll: ScrollHandle,
    limit: usize,
    locator: Option<locate::Locator>,
    rows: Vec<(String, Command)>,
}
// 按筛选后的行号移动，跳过任务说明和比较结果等不可执行的行。
fn next_row(rows: impl Iterator<Item = usize>, current: usize, forward: bool) -> Option<usize> {
    let mut first = None;
    let mut last = None;
    let mut previous = None;
    for row in rows {
        first.get_or_insert(row);
        last = Some(row);
        if forward && row > current {
            return Some(row);
        }
        if !forward && row < current {
            previous = Some(row);
        }
    }
    if forward { first } else { previous.or(last) }
}
impl Palette {
    // 键盘、鼠标与回车共用同一页结果，避免跳到末尾时渲染整个大目录。
    fn matches(&self, cx: &Context<App>) -> impl Iterator<Item = (usize, &str, &Command)> {
        let query = self.input.read(cx).value().trim().to_lowercase();
        let bindings = &cx.global::<ActivePreferences>().0.shortcuts;
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, (s, command))| {
                query.is_empty()
                    || s.to_lowercase().contains(&query)
                    || match command {
                        Command::Action(i) => {
                            SHORTCUTS[*i].matches_label(&query)
                                || (SHORTCUTS[*i].get)(bindings)
                                    .iter()
                                    .any(|key| key.to_lowercase().contains(&query))
                        }
                        Command::Tool(Tool::Favorite(id)) => SHORTCUTS
                            .iter()
                            .any(|s| s.id == id && s.matches_label(&query)),
                        _ => false,
                    }
            })
            .take(self.limit + 1)
            .enumerate()
            .map(move |(row, (index, (label, command)))| {
                if row == self.limit {
                    (self.rows.len(), tr!("palette.show_more"), &Command::More)
                } else {
                    (index, label.as_str(), command)
                }
            })
    }
}
impl App {
    pub(super) fn record_result(
        &mut self,
        outcome: &JobResult,
        cancelled: bool,
        summary: Option<&str>,
        directory: Option<&Path>,
    ) {
        let mut text = format!(
            "{} · {}",
            task_label(outcome.kind),
            if cancelled {
                tr!("palette.cancelled")
            } else {
                summary.unwrap_or(tr!("palette.finished"))
            }
        );
        for item in outcome.items.iter().filter(|i| i.result.is_err()).take(100) {
            if let Err(e) = &item.result {
                let path = item
                    .source
                    .as_ref()
                    .or(item.target.as_ref())
                    .map_or_else(String::new, |p| p.display().to_string());
                text.push_str(&format!("\n{path}  {}", crate::i18n::file_error(e)));
            }
        }
        let retry = retry_plan(&outcome.items, directory, cancelled);
        self.history.push_front(Record { text, retry });
        self.history.truncate(50);
    }
    pub(super) fn commands(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(w, cx);
            return;
        }
        if !self.focus.is_focused(w) {
            cx.propagate();
            return;
        }
        self.open_palette(self.command_rows(cx), w, cx);
    }

    fn command_rows(&self, cx: &Context<Self>) -> Vec<(String, Command)> {
        let config = &cx.global::<ActivePreferences>().0;
        let mut rows = vec![(
            tr!("palette.file_operations_and_history").into(),
            Command::History,
        )];
        if let Some(entry) = self.pane().browser.single_selected_entry()
            && entry.kind == vfs::EntryKind::File
            && archive::format::is_archive_path(&entry.path)
        {
            rows.push((
                tr!("archive_preview.title").into(),
                Command::PreviewArchive(entry.path.clone()),
            ));
        }
        for (i, s) in SHORTCUTS.iter().enumerate() {
            if s.scope != ShortcutScope::Terminal && s.id != "command_palette" {
                rows.push((s.label().to_owned(), Command::Action(i)));
            }
        }
        let mut paths = self.pane().browser.selected_paths_in_display_order();
        if let Some(path) = paths.next()
            && paths.next().is_none()
            && let Some(index) = self.pane().browser.visible_entry_index(path)
            && let Some((_, kind)) = self.entry_target(index)
        {
            for a in &config.custom_actions {
                if super::scripts::matches_target(a, path, kind) {
                    rows.push((
                        tr!("palette.script", value = a.name),
                        Command::Script(a.id, path.to_owned()),
                    ));
                }
            }
        }
        drop(paths);
        self.add_tools(&mut rows);
        rows
    }

    pub(super) fn refresh_command_labels(&mut self, cx: &Context<Self>) {
        let Some(palette) = &self.palette else {
            return;
        };
        let rows = if palette
            .rows
            .iter()
            .any(|(_, c)| matches!(c, Command::History))
        {
            self.command_rows(cx)
        } else if matches!(
            palette.rows.first(),
            Some((_, Command::Tool(Tool::Favorite(_))))
        ) {
            self.favorite_rows()
        } else {
            return;
        };
        if let Some(palette) = &mut self.palette {
            palette.rows = rows;
            palette.selected = 0;
        }
    }

    pub(super) fn copy(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(w) {
            cx.propagate();
            return;
        }
        self.across(TransferMode::Copy, w, cx);
    }
    pub(super) fn move_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(w) {
            cx.propagate();
            return;
        }
        self.across(TransferMode::Move, w, cx);
    }
    fn across(&mut self, mode: TransferMode, w: &mut Window, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        if self.location().is_some()
            && self
                .pane()
                .browser
                .selected_paths_in_display_order()
                .next()
                .is_some()
        {
            for p in self.ordered_panes() {
                if let Some(Location::Directory { path }) = p.navigation.location()
                    && Some(path.0.as_path()) != self.location()
                {
                    let verb = if mode == TransferMode::Copy {
                        tr!("file.copy")
                    } else {
                        tr!("palette.move")
                    };
                    rows.push((
                        tr!("palette.transfer_to", verb = verb, value = path.0.display()),
                        Command::Transfer(mode, path.0.clone()),
                    ));
                }
            }
        }
        if rows.is_empty() {
            rows.push((
                tr!("palette.select_files_in_a_regular_folder").into(),
                Command::Detail,
            ));
        }
        self.open_palette(rows, w, cx);
    }
    fn move_command(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(p) = &mut self.palette else {
            return;
        };
        cx.stop_propagation();
        if let Some(locator) = &mut p.locator {
            locator.move_selection(forward);
        } else {
            let selectable = p
                .matches(cx)
                .enumerate()
                .filter_map(|(row, (_, _, c))| (!matches!(c, Command::Detail)).then_some(row));
            if let Some(row) = next_row(selectable, p.selected, forward) {
                p.selected = row;
                p.scroll.scroll_to_item(row);
            }
        }
        cx.notify();
    }
    fn open_palette(
        &mut self,
        rows: Vec<(String, Command)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            return;
        }
        let input = cx.new(|cx| crate::i18n::input("palette.search_esc_to_close", w, cx));
        let events = cx.subscribe_in(&input, w, |app, _, e, w, cx| {
            if app.palette.as_ref().is_some_and(|p| p.locator.is_some()) {
                app.locator_event(e, w, cx);
                return;
            }
            if let Some(p) = &mut app.palette {
                match e {
                    InputEvent::Change => {
                        p.selected = 0;
                        p.limit = 200;
                        p.scroll.set_offset(Point::default());
                    }
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false,
                    } => {
                        let command = p
                            .matches(cx)
                            .nth(p.selected)
                            .map(|(_, _, command)| command.clone());
                        if let Some(c) = command
                            && !matches!(c, Command::Detail)
                        {
                            app.execute_command(c, w, cx);
                        }
                    }
                    _ => {}
                }
            }
            cx.notify();
        });
        input.update(cx, |i, cx| i.focus(w, cx));
        self.palette = Some(Palette {
            input,
            _events: events,
            selected: 0,
            scroll: ScrollHandle::default(),
            limit: 200,
            locator: None,
            rows,
        });
        cx.notify();
    }
    fn close_palette(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn valid_pair(&self, source: &Path, target: &Path) -> bool {
        self.location() == Some(source)
            && source != target
            && self.ordered_panes().any(|pane| {
                matches!(pane.navigation.location(), Some(Location::Directory { path }) if path.0 == target)
            })
    }

    fn execute_command(&mut self, c: Command, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(c, Command::More) {
            if let Some(p) = &mut self.palette {
                p.selected = p.limit;
                p.limit += 200;
                p.scroll.scroll_to_item(p.selected);
                cx.notify();
            }
            return;
        }
        self.close_palette(w, cx);
        if !self.pane_changes_allowed() {
            return;
        }
        match c {
            Command::Tool(tool) => self.execute_tool(tool, w, cx),
            Command::Action(i) => w.dispatch_action((SHORTCUTS[i].action)(), cx),
            Command::Script(id, path) => self.run_script(id, &path, cx),
            Command::Retry(directory, sources) => {
                self.run_file_job(
                    FileJob::Transfer {
                        directory,
                        sources: sources.into(),
                        mode: TransferMode::Copy,
                        duplicate_on_same_directory_paste: false,
                    },
                    w,
                    cx,
                );
            }
            Command::PreviewArchive(path) => {
                self.palette = None;
                self.open_archive_preview(path, w, cx);
            }
            Command::History => {
                let mut rows: Vec<_> = self
                    .file_jobs
                    .iter()
                    .map(|j| {
                        (
                            tr!(
                                "palette.in_progress",
                                value = task_label(j.kind),
                                other = j.name.as_deref().unwrap_or("")
                            ),
                            Command::Detail,
                        )
                    })
                    .collect();
                for record in &self.history {
                    rows.push((record.text.clone(), Command::Detail));
                    if let Some((dir, sources)) = &record.retry {
                        rows.push((
                            tr!(
                                "palette.retry_copy",
                                value = sources.len(),
                                other = dir.display()
                            ),
                            Command::Retry(dir.clone(), sources.clone()),
                        ));
                    }
                }
                if rows.is_empty() {
                    rows.push((
                        tr!("palette.no_tasks_in_this_window").into(),
                        Command::Detail,
                    ));
                }
                self.open_palette(rows, w, cx);
            }
            Command::Transfer(mode, directory) => {
                let sources: Vec<_> = self
                    .pane()
                    .browser
                    .selected_paths_in_display_order()
                    .map(Path::to_owned)
                    .collect();

                if !sources.is_empty()
                    && self
                        .location()
                        .is_some_and(|src| self.valid_pair(src, &directory))
                {
                    self.run_file_job(
                        FileJob::Transfer {
                            sources: sources.into(),
                            directory,
                            mode,
                            duplicate_on_same_directory_paste: false,
                        },
                        w,
                        cx,
                    );
                }
            }
            Command::Detail | Command::More => {}
        }
    }
    pub(super) fn palette_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.palette.as_ref()?;
        let theme = cx.theme();
        let hover = theme.list_hover;
        let active = theme.sidebar_accent;
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let surface = theme.background;
        let bindings = &cx.global::<ActivePreferences>().0.shortcuts;
        let rows = p
            .matches(cx)
            .enumerate()
            .map(|(row, (i, label, c))| {
                let c = c.clone();
                let icon = match &c {
                    Command::Action(index) => action_icon(&SHORTCUTS[*index]),
                    Command::Tool(Tool::Locate) => IconName::Search,
                    Command::Tool(Tool::Favorites | Tool::Favorite(_)) => IconName::Star,
                    Command::Tool(Tool::Reload) => IconName::RefreshCw,
                    Command::History => IconName::Clock,
                    Command::Retry(..) => IconName::RotateCcw,
                    Command::Script(..) => IconName::SquareTerminal,
                    Command::PreviewArchive(..) => IconName::Archive,
                    Command::More => IconName::Ellipsis,
                    _ => IconName::ChevronRight,
                };
                h_flex()
                    .id(("command", i))
                    .flex_shrink_0()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .text_sm()
                    .map(|row| {
                        if matches!(c, Command::Detail) {
                            return row.text_color(muted).child(label.to_owned());
                        }
                        let row = row
                            .min_h(px(36.))
                            .child(
                                Icon::new(icon)
                                    .size(px(15.))
                                    .text_color(muted)
                                    .flex_shrink_0(),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(label.to_owned()));
                        if let Command::Action(index) = &c {
                            let entry = &SHORTCUTS[*index];
                            return row.child(
                                h_flex()
                                    .gap_2()
                                    .max_w(relative(0.55))
                                    .overflow_hidden()
                                    .children(
                                        (entry.get)(bindings)
                                            .iter()
                                            .filter(|key| !key.is_empty())
                                            .map(|key| {
                                                binding_caps(entry, key, border, surface, muted)
                                            }),
                                    ),
                            );
                        }
                        row
                    })
                    .when(!matches!(c, Command::Detail), |d| {
                        d.cursor_pointer()
                            .rounded_md()
                            .when(row == p.selected, |d| {
                                d.bg(active)
                                    .text_color(foreground)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            })
                            .when(row != p.selected, |d| d.hover(|s| s.bg(hover)))
                            .on_click(
                                cx.listener(move |a, _, w, cx| a.execute_command(c.clone(), w, cx)),
                            )
                    })
            })
            .collect::<Vec<_>>();
        let content = if let Some(locator) = &p.locator {
            locator.view(cx)
        } else if rows.is_empty() {
            div()
                .p_3()
                .text_sm()
                .text_color(muted)
                .child(tr!("browser.no_matches"))
                .into_any_element()
        } else {
            v_flex()
                .id("command-results")
                .relative()
                .max_h(px(288.))
                .overflow_y_scroll()
                .track_scroll(&p.scroll)
                .children(rows)
                .vertical_scrollbar(&p.scroll)
                .into_any_element()
        };
        let panel =
            popup_surface("commands", cx)
                .w(px(540.))
                .max_w(relative(0.9))
                .rounded(px(12.))
                .overflow_hidden()
                .key_context("CommandPalette")
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_action(cx.listener(|a, _: &PreviousCommand, _, cx| a.move_command(false, cx)))
                .on_action(cx.listener(|a, _: &NextCommand, _, cx| a.move_command(true, cx)))
                .on_action(cx.listener(|a, _: &CancelWorkspace, w, cx| a.close_palette(w, cx)))
                .on_action(cx.listener(|a, _: &PaletteAction, w, cx| a.close_palette(w, cx)))
                .child(
                    v_flex()
                        .child(div().px_3().py_2().border_b_1().border_color(border).child(
                            Input::new(&p.input).appearance(false).prefix(
                                Icon::new(IconName::Search).size(px(16.)).text_color(muted),
                            ),
                        ))
                        .child(div().p_1p5().child(content))
                        .child(
                            h_flex()
                                .gap_3()
                                .px_3()
                                .py_1p5()
                                .border_t_1()
                                .border_color(border)
                                .text_xs()
                                .text_color(muted)
                                .bg(theme.status_bar)
                                .child(key_hint(
                                    "↑ ↓",
                                    tr!("palette.navigate_rows"),
                                    border,
                                    surface,
                                ))
                                .child(key_hint("Enter", tr!("palette.confirm"), border, surface))
                                .child(key_hint("Esc", tr!("palette.dismiss"), border, surface)),
                        ),
                );
        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000040))
                .on_click(cx.listener(|a, _, w, cx| a.close_palette(w, cx)))
                .child(panel),
        )
    }
}

fn action_icon(entry: &super::keymap::ShortcutEntry) -> IconName {
    match entry.id {
        "split_left" | "pane_left" | "previous_tab" | "navigate_back" => IconName::ArrowLeft,
        "split_pane" | "pane_right" | "next_tab" | "navigate_forward" => IconName::ArrowRight,
        "split_up" | "pane_up" => IconName::ArrowUp,
        "split_down" | "pane_down" => IconName::ArrowDown,
        "new_tab" | "zoom_in" => IconName::Plus,
        "zoom_out" => IconName::Minus,
        "close_tab" | "close_current_pane" => IconName::X,
        "reopen_tab" | "undo" => IconName::RotateCcw,
        "focus_search" | "filter_directory" => IconName::Search,
        "copy" | "copy_path" | "duplicate" | "copy_across" => IconName::Copy,
        "cut" => IconName::Scissors,
        "trash" | "permanent_delete" => IconName::Trash,
        "properties" => IconName::Info,
        "new_folder" => IconName::Folder,
        "view_list" => IconName::Rows3,
        "quick_preview" | "toggle_hidden" => IconName::Eye,
        _ => match entry.group {
            ShortcutGroup::Tabs => IconName::Columns3,
            ShortcutGroup::Navigation => IconName::ArrowRight,
            ShortcutGroup::Files => IconName::File,
            ShortcutGroup::View => IconName::LayoutGrid,
            ShortcutGroup::Terminal => IconName::SquareTerminal,
            ShortcutGroup::App => IconName::Settings,
        },
    }
}

fn retry_plan(
    items: &[daemon::job::ItemResult],
    directory: Option<&Path>,
    cancelled: bool,
) -> Option<(PathBuf, Vec<PathBuf>)> {
    directory.filter(|_| !cancelled).and_then(|dir| {
        let failed: Vec<_> = items
            .iter()
            .filter(|i| i.result.is_err())
            // 合并时子项的目标目录不同，不能重试到顶层。
            .filter(|i| i.target.as_deref().and_then(Path::parent) == Some(dir))
            .filter_map(|i| i.source.clone())
            .filter(|s| s.parent() != Some(dir))
            .collect();
        (!failed.is_empty()).then(|| (dir.to_owned(), failed))
    })
}
#[cfg(test)]
mod tests {
    use std::io;
    #[test]
    fn arrow_navigation_wraps_and_skips_non_commands() {
        let step = |current, forward| super::next_row([0, 2, 5].into_iter(), current, forward);
        assert_eq!(step(0, true), Some(2));
        assert_eq!(step(5, false), Some(2));
        assert_eq!(step(5, true), Some(0));
        assert_eq!(step(0, false), Some(5));
        assert_eq!(super::next_row(0..0, 0, true), None);
        assert_eq!(super::next_row(0..1, 0, false), Some(0));
    }
    #[test]
    fn retry_skips_successes_cancelled_and_nested_failures() {
        use daemon::job::ItemResult;
        use std::path::{Path, PathBuf};
        let dir = Some(Path::new("/out"));
        let items = ["good", "bad", "nested/bad"].map(|name| ItemResult {
            source: Some(Path::new("/in").join(name)),
            target: Some(Path::new("/out").join(name)),
            result: if name == "good" {
                Ok(())
            } else {
                Err(io::ErrorKind::PermissionDenied.into())
            },
        });
        assert_eq!(
            super::retry_plan(&items, dir, false),
            Some((PathBuf::from("/out"), vec![PathBuf::from("/in/bad")]))
        );
        assert!(super::retry_plan(&items, dir, true).is_none());
        assert!(super::retry_plan(&items, None, false).is_none());
    }
}
