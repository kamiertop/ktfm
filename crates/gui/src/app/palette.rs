mod locate;
mod tools;
use super::{
    App,
    file_area::task::task_label,
    keymap::{CancelWorkspace, NextCommand, PreviousCommand, SHORTCUTS, ShortcutScope},
    preferences::ActivePreferences,
};
use crate::components::popup_surface;
use daemon::{
    files::TransferMode,
    job::{FileJob, JobResult},
};
use gpui_kit::{
    Entity, Point, ScrollHandle, Subscription, Window,
    component::{
        ActiveTheme,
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
use std::sync::Arc;
use tools::Tool;
use uuid::Uuid;
use vfs::FileIdentity;

pub(super) struct Record {
    text: String,
    retry: Option<(PathBuf, Vec<PathBuf>)>,
}
#[derive(Clone)]
enum Command {
    Action(usize),
    Script(Uuid, PathBuf),
    History,
    Tool(Tool),
    Retry(PathBuf, Vec<PathBuf>),
    Compare(PathBuf, PathBuf),
    Fill(
        PathBuf,
        PathBuf,
        Arc<[(PathBuf, FileIdentity)]>,
        FileIdentity,
    ),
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
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, (s, _))| query.is_empty() || s.to_lowercase().contains(&query))
            .take(self.limit + 1)
            .enumerate()
            .map(move |(row, (index, (label, command)))| {
                if row == self.limit {
                    (self.rows.len(), "显示更多…", &Command::More)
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
            task_label(outcome.kind).trim_start_matches("正在"),
            if cancelled {
                "已取消"
            } else {
                summary.unwrap_or("已结束")
            }
        );
        for item in outcome.items.iter().filter(|i| i.result.is_err()).take(100) {
            if let Err(e) = &item.result {
                let path = item
                    .source
                    .as_ref()
                    .or(item.target.as_ref())
                    .map_or_else(String::new, |p| p.display().to_string());
                text.push_str(&format!("\n{path}  {e}"));
            }
        }
        let retry = retry_plan(&outcome.items, directory, cancelled);
        self.history.push_front(Record { text, retry });
        self.history.truncate(50);
    }
    pub(super) fn commands(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(w) {
            cx.propagate();
            return;
        }
        let config = &cx.global::<ActivePreferences>().0;
        let mut rows = vec![("文件任务与历史".into(), Command::History)];
        if let Some(source) = self.location() {
            for pane in self.ordered_panes() {
                if let Some(Location::Directory { path }) = pane.navigation.location()
                    && path.0 != source
                {
                    rows.push((
                        format!("比较目录 → {}", path.0.display()),
                        Command::Compare(source.to_owned(), path.0.clone()),
                    ));
                }
            }
        }
        for (i, s) in SHORTCUTS.iter().enumerate() {
            if s.scope != ShortcutScope::Terminal && s.id != "command_palette" {
                rows.push((
                    format!("{}    {}", s.label, (s.get)(&config.shortcuts).join(" / ")),
                    Command::Action(i),
                ));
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
                        format!("脚本 · {}", a.name),
                        Command::Script(a.id, path.to_owned()),
                    ));
                }
            }
        }
        drop(paths);
        self.add_tools(&mut rows);

        self.open_palette(rows, w, cx);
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
                        "复制"
                    } else {
                        "移动"
                    };
                    rows.push((
                        format!("{verb}到 {}", path.0.display()),
                        Command::Transfer(mode, path.0.clone()),
                    ));
                }
            }
        }
        if rows.is_empty() {
            rows.push((
                "请在普通目录选择文件，并在其他窗格打开目标目录".into(),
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
        let input = cx.new(|cx| InputState::new(w, cx).placeholder("搜索 · Esc 关闭"));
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
            Command::History => {
                let mut rows: Vec<_> = self
                    .file_jobs
                    .iter()
                    .map(|j| {
                        (
                            format!(
                                "进行中 · {} {}",
                                task_label(j.kind),
                                j.name.as_deref().unwrap_or("")
                            ),
                            Command::Detail,
                        )
                    })
                    .collect();
                for record in &self.history {
                    rows.push((record.text.clone(), Command::Detail));
                    if let Some((dir, sources)) = &record.retry {
                        rows.push((
                            format!("重试复制 {} 项 → {}", sources.len(), dir.display()),
                            Command::Retry(dir.clone(), sources.clone()),
                        ));
                    }
                }
                if rows.is_empty() {
                    rows.push(("本窗口暂无任务".into(), Command::Detail));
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
            Command::Compare(source, target) => {
                self.open_palette(vec![("正在比较当前层级…".into(), Command::Detail)], w, cx);
                let Some(p) = &self.palette else {
                    return;
                };
                let id = p.input.entity_id();
                let task = cx.background_spawn(async move { compare(&source, &target) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |app, cx| {
                        if let Some(p) = &mut app.palette
                            && p.input.entity_id() == id
                        {
                            p.rows = result.unwrap_or_else(|e| {
                                vec![(format!("比较失败：{e}"), Command::Detail)]
                            });
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Command::Fill(source, directory, sources, destination) => {
                if self.valid_pair(&source, &directory) {
                    self.run_file_job(
                        FileJob::Fill {
                            sources,
                            directory,
                            destination,
                        },
                        w,
                        cx,
                    );
                } else {
                    self.show_file_operation_notice("目录已改变，请重新比较".into(), true, cx);
                }
            }
            Command::Detail | Command::More => {}
        }
    }
    pub(super) fn palette_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.palette.as_ref()?;
        let hover = cx.theme().list_hover;
        let active = cx.theme().primary;
        let foreground = cx.theme().primary_foreground;
        let rows = p
            .matches(cx)
            .enumerate()
            .map(|(row, (i, label, c))| {
                let c = c.clone();
                div()
                    .id(("command", i))
                    .flex_shrink_0()
                    .p_2()
                    .child(label.to_owned())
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
        } else {
            v_flex()
                .id("command-results")
                .relative()
                .max_h(px(320.))
                .overflow_y_scroll()
                .track_scroll(&p.scroll)
                .children(rows)
                .vertical_scrollbar(&p.scroll)
                .into_any_element()
        };
        let panel = popup_surface("commands", cx)
            .w(px(540.))
            .max_w(relative(0.9))
            .p_3()
            .key_context("CommandPalette")
            .on_action(cx.listener(|a, _: &PreviousCommand, _, cx| a.move_command(false, cx)))
            .on_action(cx.listener(|a, _: &NextCommand, _, cx| a.move_command(true, cx)))
            .on_action(cx.listener(|a, _: &CancelWorkspace, w, cx| a.close_palette(w, cx)))
            .child(v_flex().gap_2().child(Input::new(&p.input)).child(content));
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000040))
                .child(panel),
        )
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
fn compare(source: &Path, target: &Path) -> std::io::Result<Vec<(String, Command)>> {
    use std::collections::BTreeMap;
    use vfs::{EntryKind, read_directory};
    let destination = FileIdentity::read(&target.canonicalize()?)?;
    let left = read_directory(source, || false)?;
    let right = read_directory(target, || false)?;
    if left.read_errors + right.read_errors != 0 {
        return Err(std::io::Error::other("部分条目无法读取，已停止比较"));
    }
    let mut index: BTreeMap<_, _> = right.entries.iter().map(|e| (&e.name, e)).collect();
    let mut rows = Vec::new();
    let mut missing = Vec::new();
    for e in left.entries {
        let status = match index.remove(&e.name) {
            None if e.kind == EntryKind::File && !e.is_hidden() => {
                missing.push((
                    e.path.clone(),
                    e.identity
                        .ok_or_else(|| std::io::Error::other("无法核对源文件身份"))?,
                ));
                "待补齐"
            }
            None => "仅源端（跳过）",
            Some(t) if t.kind != e.kind => "类型不同",
            Some(_) if e.kind != EntryKind::File => "未比较内容",
            Some(t) if t.size != e.size || t.modified != e.modified => "大小或时间不同",
            _ => continue,
        };
        rows.push((
            format!("{status} · {}", e.name.to_string_lossy()),
            Command::Detail,
        ));
    }
    rows.extend(index.values().map(|e| {
        (
            format!("仅目标端 · {}", e.name.to_string_lossy()),
            Command::Detail,
        )
    }));
    rows.insert(
        0,
        (
            format!(
                "当前层级 · {} 项差异或未比较 · 只比较类型、大小和修改时间",
                rows.len()
            ),
            Command::Detail,
        ),
    );
    if !missing.is_empty() {
        rows.push((
            format!(
                "复制全部 {} 个待补齐文件到 {}",
                missing.len(),
                target.display()
            ),
            Command::Fill(
                source.to_owned(),
                target.to_owned(),
                missing.into(),
                destination,
            ),
        ));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::{Command, compare};
    use std::{env, fs, io, process};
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
    #[test]
    fn fill_only_missing_regular_files() -> io::Result<()> {
        let root = env::temp_dir().join(format!("ktfm-test-compare-{}", process::id()));
        fs::create_dir(&root)?;
        let source = root.join("left");
        let target = root.join("right");
        fs::create_dir(&source)?;
        fs::create_dir(&target)?;
        fs::create_dir(source.join("folder"))?;
        for name in ["missing", ".hidden", "shared"] {
            fs::write(source.join(name), "a")?;
        }
        fs::write(target.join("shared"), "different")?;
        fs::write(target.join("extra"), "b")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("missing", source.join("link"))?;
        let rows = compare(&source, &target)?;
        let planned: Vec<_> = rows
            .into_iter()
            .filter_map(|(_, c)| match c {
                Command::Fill(_, _, paths, _) => {
                    Some(paths.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())
                }
                _ => None,
            })
            .collect();
        assert_eq!(planned, vec![vec![source.join("missing")]]);
        assert_eq!(fs::read_to_string(target.join("shared"))?, "different");
        fs::remove_dir_all(root)
    }
}
