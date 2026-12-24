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
                tr!("palette.unpin_tab")
            } else {
                tr!("palette.pin_tab")
            },
            Tool::Pin,
        );
        add(
            if self.pane().locked {
                tr!("palette.unlock_folder")
            } else {
                tr!("palette.lock_folder")
            },
            Tool::Lock,
        );
        if self.location().is_some() {
            add(
                if self.pane().browser.waiting_for_directory() {
                    tr!("palette.reload_folder_stop_waiting")
                } else {
                    tr!("palette.reload_folder")
                },
                Tool::Reload,
            );
        }
        add(tr!("palette.quick_file_search"), Tool::Locate);
        add(tr!("palette.manage_favorite_commands"), Tool::Favorites);
        if let Some(dir) = self.location() {
            let saved = self
                .directory_modes
                .iter()
                .any(|(p, m)| p.0 == dir && *m == self.pane().view_mode);
            add(
                if saved {
                    tr!("palette.forget_view_for_this_folder")
                } else {
                    tr!("palette.remember_current_view_for_this_folder")
                },
                Tool::View,
            );
            for (name, content) in [
                (tr!("palette.notes_md"), tr!("palette.notes_content")),
                (tr!("palette.script_sh"), "#!/bin/sh\n"),
                (tr!("palette.document_txt"), ""),
            ] {
                add(
                    &tr!("palette.new_from_template", name = name),
                    Tool::Edit(dir.join(name), LocalEdit::Template(content)),
                );
            }
            #[cfg(target_os = "linux")]
            if let Some(e) = self.pane().browser.single_selected_entry()
                && e.path.parent() == Some(dir)
                && let Some(identity) = e.identity
            {
                add(
                    tr!("palette.create_symbolic_link_name_link"),
                    Tool::Edit(e.path.clone(), LocalEdit::Soft(identity)),
                );
                if e.kind == vfs::EntryKind::File {
                    add(
                        tr!("palette.create_hard_link_name_hardlink"),
                        Tool::Edit(e.path.clone(), LocalEdit::Hard(identity)),
                    );
                    for mode in [0o600, 0o644, 0o700, 0o755] {
                        add(
                            &tr!(
                                "palette.permissions",
                                mode = format!("{:o}", mode),
                                value = e.name.to_string_lossy()
                            ),
                            Tool::Edit(e.path.clone(), LocalEdit::Mode(identity, mode)),
                        );
                    }
                }
            }
        }
        prioritize_favorites(rows, &self.favorites);
    }

    pub(super) fn favorite_rows(&self) -> Vec<(String, Command)> {
        SHORTCUTS
            .iter()
            .filter(|s| s.scope != ShortcutScope::Terminal && s.id != "command_palette")
            .map(|s| {
                let action = if self.favorites.iter().any(|f| f == s.id) {
                    tr!("palette.remove_from_favorites")
                } else {
                    tr!("palette.add_to_favorites")
                };
                (
                    format!("{action} · {}", s.label()),
                    Command::Tool(Tool::Favorite(s.id.into())),
                )
            })
            .collect()
    }

    pub(super) fn execute_tool(&mut self, t: Tool, w: &mut Window, cx: &mut Context<Self>) {
        let save = matches!(t, Tool::Pin | Tool::Lock);
        match t {
            Tool::Pin => self.tabs[self.active_tab].pinned = !self.tab().pinned,
            Tool::Lock => self.pane_mut().locked = !self.pane().locked,
            Tool::Reload => self.reload_directory(cx),
            Tool::Locate => self.open_locator(w, cx),
            Tool::Favorites => {
                let rows = self.favorite_rows();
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
                        app.show_file_operation_notice(tr!("palette.saved").into(), false, cx);
                    }
                    Err(e) => app.show_file_operation_notice(
                        tr!("palette.could_not_save", e = e),
                        true,
                        cx,
                    ),
                });
            },
        );
    }
}

// 收藏只关联注册表中的动作 ID，显示文案和星标不参与判定。
fn prioritize_favorites(rows: &mut [(String, Command)], favorites: &[String]) {
    let favorite = |command: &Command| matches!(command, Command::Action(i) if favorites.iter().any(|f| f == SHORTCUTS[*i].id));
    rows.sort_by_cached_key(|(_, command)| !favorite(command));
    for (label, _) in rows.iter_mut().take_while(|(_, command)| favorite(command)) {
        label.insert_str(0, "★ ");
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, SHORTCUTS, prioritize_favorites};

    #[test]
    fn favorite_order_ignores_display_text() {
        let copy = SHORTCUTS.iter().position(|s| s.id == "copy").unwrap();
        let mut rows = [
            ("History".into(), Command::History),
            ("★ Notes".into(), Command::Detail),
            ("复制".into(), Command::Action(copy)),
        ];
        prioritize_favorites(&mut rows, &["copy".into()]);
        assert_eq!(
            rows.map(|(label, _)| label),
            ["★ 复制", "History", "★ Notes"]
        );
    }
}
