use super::{App, Command, SHORTCUTS, ShortcutScope};
use crate::app::io_queue::IoQueue;
use daemon::{files::LocalEdit, job::FileJob};
use gpui_kit::{Window, prelude::*};
use settings::config::workspace::{SavedPath, Workspace};
use std::path::PathBuf;

#[derive(Clone)]
pub(super) enum Tool {
    Pin,
    Lock,
    View,
    Favorites,
    Favorite(String),
    Reload,
    Locate,
    Edit(PathBuf, LocalEdit),
}
impl App {
    pub(super) fn add_tools(&self, rows: &mut Vec<(String, Command)>) {
        let mut add = |label: &str, t| rows.push((label.to_owned(), Command::Tool(t)));
        add(
            if self.tab().pinned {
                "取消固定标签页"
            } else {
                "固定标签页"
            },
            Tool::Pin,
        );
        add(
            if self.pane().locked {
                "解锁目录"
            } else {
                "锁定目录 · 导航时打开新标签页"
            },
            Tool::Lock,
        );
        if self.location().is_some() {
            add(
                if self.pane().browser.waiting_for_directory() {
                    "重新读取目录 · 放弃当前等待"
                } else {
                    "重新读取目录"
                },
                Tool::Reload,
            );
        }
        add("快速定位文件", Tool::Locate);
        add("管理收藏操作", Tool::Favorites);
        if let Some(dir) = self.location() {
            let saved = self
                .directory_modes
                .iter()
                .any(|(p, m)| p.0 == dir && *m == self.pane().view_mode);
            add(
                if saved {
                    "忘记此目录的视图"
                } else {
                    "记住此目录当前视图"
                },
                Tool::View,
            );
            for (name, content) in [
                ("笔记.md", "# 笔记\n"),
                ("脚本.sh", "#!/bin/sh\n"),
                ("文档.txt", ""),
            ] {
                add(
                    &format!("从模板新建 {name}"),
                    Tool::Edit(dir.join(name), LocalEdit::Template(content)),
                );
            }
            #[cfg(target_os = "linux")]
            if let Some(e) = self.pane().browser.single_selected_entry()
                && e.path.parent() == Some(dir)
                && let Some(identity) = e.identity
            {
                add(
                    "创建软链接 · 原名.link",
                    Tool::Edit(e.path.clone(), LocalEdit::Soft(identity)),
                );
                if e.kind == vfs::EntryKind::File {
                    add(
                        "创建硬链接 · 原名.hardlink",
                        Tool::Edit(e.path.clone(), LocalEdit::Hard(identity)),
                    );
                    for mode in [0o600, 0o644, 0o700, 0o755] {
                        add(
                            &format!("设置权限 {mode:o} · {}", e.name.to_string_lossy()),
                            Tool::Edit(e.path.clone(), LocalEdit::Mode(identity, mode)),
                        );
                    }
                }
            }
        }
        for (label, command) in rows.iter_mut() {
            if let Command::Action(i) = command
                && self.favorites.iter().any(|f| f == SHORTCUTS[*i].id)
            {
                label.insert_str(0, "★ ");
            }
        }
        rows.sort_by_key(|(s, _)| !s.starts_with('★'));
    }
    pub(super) fn execute_tool(&mut self, t: Tool, w: &mut Window, cx: &mut Context<Self>) {
        let save = matches!(t, Tool::Pin | Tool::Lock);
        match t {
            Tool::Pin => self.tabs[self.active_tab].pinned = !self.tab().pinned,
            Tool::Lock => self.pane_mut().locked = !self.pane().locked,
            Tool::Reload => self.reload_directory(cx),
            Tool::Locate => self.open_locator(w, cx),
            Tool::Favorites => {
                let rows = SHORTCUTS
                    .iter()
                    .filter(|s| s.scope != ShortcutScope::Terminal && s.id != "command_palette")
                    .map(|s| {
                        let action = if self.favorites.iter().any(|f| f == s.id) {
                            "取消收藏"
                        } else {
                            "收藏"
                        };
                        (
                            format!("{action} · {}", s.label),
                            Command::Tool(Tool::Favorite(s.id.into())),
                        )
                    })
                    .collect();
                self.open_palette(rows, w, cx);
            }
            Tool::Favorite(label) => {
                let add = !self.favorites.contains(&label);
                self.update_tools(
                    move |ws| {
                        ws.favorite_commands.retain(|f| *f != label);
                        if add {
                            ws.favorite_commands.push(label);
                        }
                    },
                    cx,
                );
            }
            Tool::View => {
                let Some(path) = self.location().map(|p| SavedPath(p.to_owned())) else {
                    return;
                };
                let mode = self.pane().view_mode;
                let add = !self.directory_modes.contains(&(path.clone(), mode));
                self.update_tools(
                    move |ws| {
                        ws.directory_modes.retain(|(p, _)| p != &path);
                        if add {
                            ws.directory_modes.push((path, mode));
                        }
                    },
                    cx,
                );
            }
            Tool::Edit(path, edit) => {
                if path.parent() == self.location() {
                    self.run_file_job(FileJob::LocalEdit { path, edit }, w, cx);
                }
            }
        }
        if save {
            self.save_workspace(cx);
        }
        cx.notify();
    }
    fn update_tools(
        &self,
        change: impl FnOnce(&mut Workspace) + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.weak_entity();
        IoQueue::submit(
            cx,
            move || Workspace::update(change),
            move |result, cx| {
                let _ = owner.update(cx, |app, cx| match result {
                    Ok(ws) => {
                        app.directory_modes = ws.directory_modes;
                        app.favorites = ws.favorite_commands;
                        app.show_file_operation_notice("已保存".into(), false, cx);
                    }
                    Err(e) => app.show_file_operation_notice(format!("保存失败：{e}"), true, cx),
                });
            },
        );
    }
}
