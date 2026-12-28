#[cfg(target_os = "linux")]
pub(super) mod desktop;
#[cfg(target_os = "linux")]
pub(super) mod updates;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use daemon::files::TransferMode;
#[cfg(not(target_os = "linux"))]
use gpui_kit::AnyElement;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::{ActiveTheme, TitleBar, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AppContext, Decorations, Entity, FocusHandle, Global, MouseButton, MouseDownEvent,
    NavigationDirection, Result, ScrollHandle, Task, Window, WindowBackgroundAppearance,
    WindowDecorations, WindowHandle, WindowOptions, div, px, size,
};
use settings::config::AppConfig;
use settings::config::bookmark::{BookmarkKind, Bookmarks};
use settings::config::shortcuts::ShortcutConfig;
use settings::config::tab::{Location, SplitLayout};
use settings::config::workspace::Workspace;

use super::bookmarks::{BookmarkProperties, BookmarkRename};
use super::browser::{FileSelectionDirection, RecentDirectories, SearchTarget};
use super::file_operations::{
    FileAction, FileClipboard, FileJobs, FileNameEditor, FileOperationNotice, FileProperties,
    RunningFileJob,
};
use super::io_queue::IoQueue;
use super::keymap;
use super::keymap::{
    CloseCurrentPane, CloseTab, NewTab, OpenPreferences, OpenTerminal, PaneDown, PaneLeft,
    PaneRight, PaneUp, SplitDown, SplitLeft, SplitPane, SplitUp,
};

use super::preferences::{ActivePreferences, Preferences};
#[cfg(target_os = "linux")]
use super::quick_preview::QuickPreview;
use super::tabs::{BrowserTab, TabSeed, restore_tabs};
use super::tags::{TagEditor, TagState};
use super::thumbnails::Thumbnails;
use super::trash::{TrashConfirmation, TrashFailurePrompt};
use super::volumes::{SharedStorage, StorageDevices, VolumeUnlock, VolumeUnmounted};
use super::window_geometry::{self, GeometrySaver};
use super::workspace::WorkspaceWriter;
use crate::app::window_resize;
use crate::model::{default_bookmarks, home_directory};
use crate::style::{
    APP_ID, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, WINDOW_RADIUS, apply_fonts, apply_theme,
};
use settings::config::general::{StartupBehavior, ThemePreference};
use settings::config::view::ViewMode;

/// 侧栏标签分组的展开状态。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TagsSection {
    #[default]
    Expanded,
    Collapsed,
}

/// 文件管理器主视图，持有导航历史、搜索输入和显示设置。
pub struct App {
    pub(super) tab_scroll: ScrollHandle,
    pub(super) tab_hover: Option<(uuid::Uuid, Task<()>)>,
    pub(super) page_drag: Option<super::tabs::PageDrag>,
    pub(super) tabs: Vec<BrowserTab>,
    pub(super) closed_tabs: Vec<TabSeed>,
    pub(super) active_tab: usize,
    pub(super) thumbnails: Thumbnails,
    pub(super) recent_directories: RecentDirectories,
    pub(super) pane_target: usize,

    pub(super) sidebar_width: gpui_kit::Pixels,
    pub(super) sidebar_resizable_state: Entity<ResizableState>,
    pub(super) tags_section: TagsSection,
    pub(super) focus: FocusHandle,
    pub(super) file_jobs: Vec<RunningFileJob>,
    pub(super) file_operation_notice: Option<FileOperationNotice>,
    pub(super) file_name_editor: Option<FileNameEditor>,
    pub(super) file_properties: Option<FileProperties>,
    pub(super) trash_confirmation: Option<TrashConfirmation>,
    pub(super) trash_failure_prompt: Option<TrashFailurePrompt>,
    #[cfg(target_os = "linux")]
    pub(super) open_with: Option<super::open_with::OpenWith>,
    #[cfg(target_os = "linux")]
    pub(super) preview: QuickPreview,
    pub(super) archive_preview: Option<super::archive_preview::ArchivePreview>,
    pub(super) terminal_close: Option<super::terminal_close_dialog::TerminalCloseConfirmation>,
    pub(super) update_dialog: Option<super::update_dialog::UpdateDialog>,
    pub(super) bookmarks: Entity<Bookmarks>,
    pub(super) bookmark_rename: Option<BookmarkRename>,
    pub(super) bookmark_properties: Option<BookmarkProperties>,
    pub(super) persist_session: bool,
    pub(super) session_save: Option<Task<()>>,
    pub(super) tag_state: Entity<TagState>,
    pub(super) tag_error: Option<String>,
    pub(super) directory_modes: Vec<(settings::config::workspace::SavedPath, ViewMode)>,
    pub(super) favorites: Vec<String>,
    pub(super) palette: Option<super::palette::Palette>,
    pub(super) history: VecDeque<super::palette::Record>,
    pub(super) workspace_dialog: Option<super::workspace::WorkspaceDialog>,
    pub(super) workspace_writable: bool,
    pub(super) workspace_error: Option<String>,
    pub(super) tag_editor: Option<TagEditor>,
    pub(super) storage: Entity<StorageDevices>,
    pub(super) volume_unlock: Option<VolumeUnlock>,
    pub(super) home: Option<PathBuf>,
    pub(super) preferences: Option<WindowHandle<Preferences>>,
    pub(super) preferences_opening: bool,
}

struct SharedTags(Entity<TagState>);

impl Global for SharedTags {}

struct WindowTarget {
    tab: TabSeed,
    bookmarks: Option<Entity<Bookmarks>>,
}

impl App {
    pub fn open_main_window(cx: &mut gpui_kit::App) {
        cx.set_global(FileClipboard::default());
        keymap::bind_fixed_keys(cx);
        cx.set_global(FileJobs::default());
        let writer = WorkspaceWriter::default();
        cx.set_global(writer.clone());
        match IoQueue::new() {
            Ok(io) => cx.set_global(io),
            Err(error) => {
                tracing::error!(%error, "无法启动存储线程");
                cx.quit();
                return;
            }
        }
        cx.set_global(GeometrySaver::default());
        cx.on_app_quit(move |cx| {
            GeometrySaver::flush(cx);
            cx.global_mut::<IoQueue>().finish();
            writer.flush();
            std::future::ready(())
        })
        .detach();

        SharedStorage::install(cx);
        let tags = cx.new(|_| TagState::loading());
        cx.set_global(SharedTags(tags.clone()));
        // 总线按需启动时，等首条请求决定目录，避免额外打开主页或恢复上次会话。
        #[cfg(target_os = "linux")]
        if std::env::args_os()
            .skip(1)
            .eq([sys::file_manager::ACTIVATION_ARG])
        {
            // 旧的总线缓存可能在用户关闭自动接管后仍尝试启动。
            if AppConfig::load_from_file()
                .is_ok_and(|config| config.general.file_manager_mode.activates_on_demand())
            {
                desktop::start_on_demand(cx);
            } else {
                cx.quit();
            }
            return;
        }
        let open_window = Self::open_window_at(cx, None);
        cx.spawn(async move |cx| match open_window.await {
            Ok(_) => cx.update(|cx| {
                TagState::load_in_background(&tags, cx);
                cx.activate(true);
            }),
            Err(error) => {
                tracing::error!(error = %format_args!("{error:#}"), "无法打开窗口");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    }

    fn open_window_at(
        cx: &mut gpui_kit::App,
        target: Option<WindowTarget>,
    ) -> Task<Result<WindowHandle<Self>>> {
        let workspace = Workspace::load();
        let saved_size = workspace
            .as_ref()
            .ok()
            .and_then(|workspace| workspace.window_size);
        let options = WindowOptions {
            app_id: Some(APP_ID.into()),
            // 恢复上次记住的窗口大小，没有记录时退回默认大小
            window_bounds: Some(window_geometry::startup_bounds(saved_size, cx)),
            window_min_size: Some(size(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)),
            window_background: WindowBackgroundAppearance::Transparent,
            window_decorations: Some(WindowDecorations::Client),
            ..TitleBar::window_options()
        };
        cx.open_window(options, |window, cx| {
            cx.new(|cx| Self::new(window, target, workspace, cx))
        })
    }

    pub(super) fn open_new_window(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let request = self.open_tab_window(TabSeed::single(Some(Location::directory(path))), cx);
        cx.spawn(async move |owner, cx| {
            if let Err(error) = request.await {
                let _ = owner.update(cx, |this, cx| {
                    this.workspace_error =
                        Some(tr!("tab.could_not_open_new_window", error = error));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn open_tab_window(
        &self,
        tab: TabSeed,
        cx: &mut Context<Self>,
    ) -> Task<Result<WindowHandle<Self>>> {
        Self::open_window_at(
            cx,
            Some(WindowTarget {
                tab,
                bookmarks: Some(self.bookmarks.clone()),
            }),
        )
    }

    fn new(
        window: &mut Window,
        target: Option<WindowTarget>,
        workspace: settings::Result<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let home = home_directory();
        let main_window = target
            .as_ref()
            .is_none_or(|target| target.bookmarks.is_none());
        let normal_start = target.is_none();
        let targets = if normal_start {
            launch_targets(crate::cli::positional_paths(std::env::args_os().skip(1)).into_iter())
        } else {
            Vec::new()
        };
        let restore_session = normal_start && targets.is_empty();
        if main_window {
            let mut config = AppConfig::load_from_file().unwrap_or_else(|error| {
                tracing::warn!(%error, "无法加载配置");
                AppConfig::default()
            });
            crate::i18n::apply(config.general.language, cx);
            if let Err(error) = keymap::bind_all(&config.shortcuts, cx) {
                // 键位无效时退回默认配置，保证窗口按键始终可用。
                tracing::warn!(%error, "无法加载快捷键");
                config.shortcuts = ShortcutConfig::default();
                let _ = keymap::bind_all(&config.shortcuts, cx);
            }
            apply_theme(config.general.theme, window.appearance(), cx);
            if config.fonts != settings::config::font::FontConfig::default() {
                apply_fonts(&config.fonts, cx);
            }
            cx.set_global(ActivePreferences(config));
        }
        window
            .observe_window_appearance(|window, cx| {
                if cx.global::<ActivePreferences>().0.general.theme == ThemePreference::System {
                    apply_theme(ThemePreference::System, window.appearance(), cx);
                }
            })
            .detach();
        let (mut workspace, workspace_error) = match workspace {
            Ok(workspace) => (workspace, None),
            Err(error) if !main_window => {
                tracing::warn!(%error, "无法读取窗口大小");
                (Workspace::default(), None)
            }
            Err(error) => (
                Workspace::default(),
                Some(tr!("workspace.could_not_load_workspace", error = error)),
            ),
        };
        if main_window {
            let config = cx.global::<ActivePreferences>().0.view.recent;
            cx.set_global(super::workspace::Recent::new(
                workspace.recent.clone(),
                config,
            ));
            cx.set_global(super::file_table::FileColumnPreferences(
                workspace.file_list_columns.clone().normalize(),
            ));
        }
        // 首次启动把 XDG 常用目录播种为普通书签（显示名跟随实际目录名，
        // 由用户 user-dirs 配置决定）。主目录固定在侧栏顶部，不参与播种。
        // 只播种一次，之后用户的增删不会被下次启动覆盖。
        if main_window && workspace_error.is_none() && !workspace.default_directories_seeded {
            let directories = default_bookmarks();
            match Workspace::update(|stored| {
                if stored.default_directories_seeded {
                    return;
                }
                for path in directories {
                    if stored.bookmarks.find(&path).is_none() {
                        stored.bookmarks.add(path, BookmarkKind::Directory);
                    }
                }
                stored.default_directories_seeded = true;
            }) {
                Ok(stored) => workspace = stored,
                Err(error) => tracing::warn!(%error, "无法播种默认书签"),
            }
        }
        let tag_state = cx.global::<SharedTags>().0.clone();
        let sidebar_width = workspace
            .sidebar_width
            .filter(|width| width.is_finite())
            .map_or(crate::style::SIDEBAR_WIDTH, |width| {
                px(width).clamp(
                    crate::style::SIDEBAR_MIN_WIDTH,
                    crate::style::SIDEBAR_MAX_WIDTH,
                )
            });
        let (tabs, active_tab, bookmarks) = if let Some(target) = target {
            let bookmarks = target
                .bookmarks
                .unwrap_or_else(|| cx.new(|_| std::mem::take(&mut workspace.bookmarks)));
            (vec![target.tab], 0, bookmarks)
        } else {
            let (tabs, active_tab) =
                match &cx.global::<ActivePreferences>().0.general.startup_behavior {
                    _ if !targets.is_empty() => (
                        targets
                            .into_iter()
                            .map(|(directory, files)| TabSeed::revealing(directory, files))
                            .collect(),
                        0,
                    ),
                    StartupBehavior::RestoreLastDir => {
                        restore_tabs(&workspace, tag_state.read(cx).loaded_tags(), home.clone())
                    }
                    behavior => {
                        let path = match behavior {
                            StartupBehavior::OpenSpecifiedDir(path) if path.is_absolute() => {
                                Some(path.clone())
                            }
                            StartupBehavior::OpenSpecifiedDir(path) => {
                                home.as_ref().map(|home| home.join(path))
                            }
                            _ => home.clone(),
                        };
                        (vec![TabSeed::single(path.map(Location::directory))], 0)
                    }
                };
            let bookmarks = cx.new(|_| std::mem::take(&mut workspace.bookmarks));
            (tabs, active_tab, bookmarks)
        };

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let tabs = tabs
            .into_iter()
            .map(|seed| seed.build(window, cx))
            .collect();

        let mut app = Self {
            tab_scroll: ScrollHandle::new(),
            closed_tabs: Vec::new(),
            tab_hover: None,
            page_drag: None,
            focus,
            file_jobs: Vec::new(),
            file_operation_notice: None,
            file_name_editor: None,
            file_properties: None,
            trash_confirmation: None,
            trash_failure_prompt: None,
            #[cfg(target_os = "linux")]
            open_with: None,
            #[cfg(target_os = "linux")]
            preview: QuickPreview::default(),
            archive_preview: None,
            terminal_close: None,
            update_dialog: None,
            tabs,
            active_tab,
            thumbnails: Thumbnails::new(
                cx.global::<ActivePreferences>()
                    .0
                    .view
                    .use_gnome_thumbnail_factory,
            ),
            recent_directories: RecentDirectories::default(),
            pane_target: 0,

            sidebar_width,
            sidebar_resizable_state: cx.new(|_| ResizableState::default()),
            tags_section: TagsSection::default(),
            bookmarks,
            bookmark_rename: None,
            bookmark_properties: None,
            // 从桌面打开的目录不覆盖普通启动时恢复的会话。
            persist_session: restore_session,
            session_save: None,
            tag_state,
            tag_error: None,
            directory_modes: workspace.directory_modes,
            favorites: workspace.favorite_commands,
            palette: None,
            history: VecDeque::new(),
            workspace_dialog: None,
            workspace_writable: workspace_error.is_none(),
            workspace_error,
            tag_editor: None,
            storage: cx.global::<SharedStorage>().state.clone(),
            volume_unlock: None,
            home,
            preferences: None,
            preferences_opening: false,
        };
        cx.observe_global::<super::file_table::FileColumnPreferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global_in::<crate::i18n::LanguageChanged>(window, |this, _, cx| {
            this.refresh_command_labels(cx);
            cx.notify();
        })
        .detach();
        cx.observe_global::<ActivePreferences>(|this, cx| {
            this.thumbnails.set_desktop_preference(
                cx.global::<ActivePreferences>()
                    .0
                    .view
                    .use_gnome_thumbnail_factory,
                cx,
            );
            this.sync_recent_config(cx);
            if !cx.global::<ActivePreferences>().0.view.remember_tab_state {
                this.clear_saved_tab_states();
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<super::workspace::Recent>(|this, cx| {
            for index in 0..this.tab().panes.len() {
                this.with_pane(this.tab().panes[index].id, |app| {
                    if app.current_location() == Some(&Location::Recent) {
                        app.refresh_directory(cx);
                    }
                });
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<FileClipboard>(|_, cx| cx.notify())
            .detach();
        // 切回窗口时同步其他应用复制的文件，让菜单中的“粘贴”及时可用。
        #[cfg(target_os = "linux")]
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.sync_system_clipboard(cx);
            }
        })
        .detach();
        cx.observe(&app.bookmarks, |_, _, cx| cx.notify()).detach();
        if main_window {
            let writer = cx.global::<WorkspaceWriter>().clone();
            writer.watch_bookmarks(&app.bookmarks, cx);
            let release_writer = writer.clone();
            cx.on_release(move |app, _| app.flush_session(&release_writer))
                .detach();
            cx.on_app_quit(move |app, _| {
                app.flush_session(&writer);
                std::future::ready(())
            })
            .detach();
        }
        cx.subscribe_in(&app.tag_state, window, |this, _, event, window, cx| {
            this.sync_tags_in_panes(event, window, cx);
        })
        .detach();
        cx.observe(&app.storage, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(
            &app.storage,
            window,
            |app, _, event: &VolumeUnmounted, window, cx| {
                app.leave_unmounted_volume(&event.0, window, cx);
            },
        )
        .detach();
        GeometrySaver::observe(window, cx);
        #[cfg(target_os = "linux")]
        {
            if normal_start {
                desktop::install(app.bookmarks.clone(), restore_session, cx);
            } else if main_window {
                desktop::attach_first_window(app.bookmarks.clone(), cx);
                TagState::load_in_background(&app.tag_state, cx);
            }
            cx.observe_global::<desktop::Desktop>(|_, cx| cx.notify())
                .detach();
        }
        app.activate_tab(window, cx);
        app
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        self.close_missing_file_rename(window, cx);
        #[cfg(target_os = "linux")]
        let open_with = self.open_with_dialog(window, cx);
        #[cfg(not(target_os = "linux"))]
        let open_with = Option::<AnyElement>::None;
        let square = window.is_maximized()
            || window.is_fullscreen()
            || matches!(window.window_decorations(), Decorations::Client { tiling } if tiling.is_tiled());
        // 窗口最大化或全屏时，圆角为 0，避免与系统边框冲突
        let radius = if square { px(0.) } else { WINDOW_RADIUS };
        // 窗口最大化或全屏时，边框为 0
        let border = if square { px(0.) } else { px(1.) };
        let searching =
            self.recursive_search() || self.pane().browser.search_options.local_filter();
        let clipboard_mode = cx.global::<FileClipboard>().cancellable_mode();
        v_flex()
            .id("file-manager")
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                if event.button == MouseButton::Left {
                    this.page_drag = None;
                    this.tab_hover = None;
                }
            }))
            .capture_any_mouse_up(cx.listener(Self::finish_page_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_page_drag))
            .font_family(cx.theme().font_family.clone())
            .key_context(match (clipboard_mode, searching) {
                (Some(TransferMode::Move), true) => "FileManager PendingFileCut SearchingDirectory",
                (Some(TransferMode::Move), false) => "FileManager PendingFileCut",
                (Some(TransferMode::Copy), false) => "FileManager PendingFileCopy",
                (_, true) => "FileManager SearchingDirectory",
                (None, false) => "FileManager",
            })
            .track_focus(&self.focus)
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                let MouseButton::Navigate(direction) = event.button else {
                    return;
                };
                let Some(direction) = keymap::mouse_history_direction(
                    &cx.global::<ActivePreferences>().0.shortcuts,
                    direction,
                ) else {
                    return;
                };
                if !this.pane_changes_allowed() {
                    return;
                }
                cx.stop_propagation();
                match direction {
                    NavigationDirection::Back => this.go_back(window, cx),
                    NavigationDirection::Forward => this.go_forward(window, cx),
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::NavigateBack, window, cx| {
                if this.focus.is_focused(window) && this.pane_changes_allowed() {
                    this.go_back(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &keymap::NavigateForward, window, cx| {
                    if this.focus.is_focused(window) && this.pane_changes_allowed() {
                        this.go_forward(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::CancelFileClipboard, window, cx| {
                    if this.focus.is_focused(window) && this.pane_changes_allowed() {
                        cx.global_mut::<FileClipboard>().cancel();
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .on_action(cx.listener(|this, action: &FileAction, window, cx| {
                this.file_shortcut(*action, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::EditPath, window, cx| {
                let pane_id = this.tab().focused_pane().id;
                this.with_pane(pane_id, |this| {
                    this.focus_location_input(SearchTarget::Address, window, cx)
                });
            }))
            .on_action(
                cx.listener(|this, _: &keymap::FilterDirectory, window, cx| {
                    if !this.focus.is_focused(window) {
                        cx.propagate();
                        return;
                    }
                    let pane_id = this.tab().focused_pane().id;
                    this.with_pane(pane_id, |this| {
                        this.focus_location_input(SearchTarget::Filter, window, cx)
                    });
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ToggleHidden, window, cx| {
                if this.focus.is_focused(window)
                    && this.pane_changes_allowed()
                    && !this.at_trash_root()
                {
                    this.set_show_hidden_files(!this.pane().browser.show_hidden, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::FocusSearch, window, cx| {
                let pane_id = this.tab().focused_pane().id;
                this.with_pane(pane_id, |this| this.focus_search(window, cx));
            }))
            .on_action(cx.listener(|this, _: &keymap::CancelSearch, window, cx| {
                this.cancel_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ZoomIn, window, cx| {
                this.file_zoom_shortcut(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ZoomOut, window, cx| {
                this.file_zoom_shortcut(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ViewGrid, window, cx| {
                this.view_mode_shortcut(ViewMode::Grid, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ViewList, window, cx| {
                this.view_mode_shortcut(ViewMode::List, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &OpenTerminal, window, cx| this.toggle_terminal(window, cx)),
            )
            .on_action(cx.listener(|this, _: &keymap::Palette, w, cx| this.commands(w, cx)))
            .on_action(cx.listener(|this, _: &keymap::CopyAcross, w, cx| this.copy(w, cx)))
            .on_action(cx.listener(|this, _: &keymap::MoveAcross, w, cx| this.move_files(w, cx)))
            .on_action(cx.listener(|this, _: &OpenPreferences, _, cx| this.open_preferences(cx)))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                if this.file_name_editor.is_none()
                    && this.file_properties.is_none()
                    && this.tag_editor.is_none()
                    && this.volume_unlock.is_none()
                {
                    this.open_new_tab(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &keymap::NextTab, window, cx| {
                    this.cycle_tab(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::PreviousTab, window, cx| {
                this.cycle_tab(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::ReopenTab, window, cx| {
                this.reopen_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.file_name_editor.is_none()
                    && this.file_properties.is_none()
                    && this.tag_editor.is_none()
                    && this.volume_unlock.is_none()
                {
                    this.close_tab(this.active_tab, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SplitPane, window, cx| {
                this.open_split(SplitLayout::SideBySide, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                this.open_split(SplitLayout::Stacked, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitLeft, window, cx| {
                this.open_split(SplitLayout::SideBySide, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitUp, window, cx| {
                this.open_split(SplitLayout::Stacked, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PaneLeft, window, cx| {
                this.focus_split_pane(SplitLayout::SideBySide, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PaneRight, window, cx| {
                this.focus_split_pane(SplitLayout::SideBySide, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PaneUp, window, cx| {
                this.focus_split_pane(SplitLayout::Stacked, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PaneDown, window, cx| {
                this.focus_split_pane(SplitLayout::Stacked, true, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::SelectFirstFile, window, cx| {
                    this.focus_file_boundary(true, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::SelectLastFile, window, cx| {
                this.focus_file_boundary(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SelectFileUp, window, cx| {
                this.move_file_selection(FileSelectionDirection::Up, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SelectFileDown, window, cx| {
                this.move_file_selection(FileSelectionDirection::Down, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SelectFileLeft, window, cx| {
                this.move_file_selection(FileSelectionDirection::Left, false, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::SelectFileRight, window, cx| {
                    this.move_file_selection(FileSelectionDirection::Right, false, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ExtendFileSelectionUp, window, cx| {
                    this.move_file_selection(FileSelectionDirection::Up, true, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ExtendFileSelectionDown, window, cx| {
                    this.move_file_selection(FileSelectionDirection::Down, true, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ExtendFileSelectionLeft, window, cx| {
                    this.move_file_selection(FileSelectionDirection::Left, true, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ExtendFileSelectionRight, window, cx| {
                    this.move_file_selection(FileSelectionDirection::Right, true, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &CloseCurrentPane, window, cx| {
                this.close_current_pane(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::OpenSelectedEntry, window, cx| {
                    this.open_selected_entry(window, cx);
                }),
            )
            .map(|view| {
                #[cfg(target_os = "linux")]
                let view = view
                    .on_action(cx.listener(|this, _: &keymap::OpenFileWith, window, cx| {
                        this.open_with_shortcut(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::QuickPreview, window, cx| {
                        this.quick_preview_shortcut(window, cx);
                    }));
                view
            })
            .relative()
            .size_full()
            .rounded(radius)
            .overflow_hidden()
            .border(border)
            .border_color(cx.theme().border)
            // 左侧底色在外框上一并绘制，避免叠加两个圆角露出底色。
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().foreground)
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar_and_panes(border, window, cx)),
            )
            .when(
                !square
                    && window.is_resizable()
                    && matches!(window.window_decorations(), Decorations::Client { .. }),
                |frame| frame.children(window_resize::handles()),
            )
            .children(self.bookmark_rename_view(cx))
            .children(self.bookmark_properties_dialog(cx))
            .children(self.palette_view(cx))
            .children(self.workspace_dialog(cx))
            .children(self.file_name_dialog(window.viewport_size().height, cx))
            .children(self.file_properties_dialog(cx))
            .children(self.trash_confirmation_dialog(window, cx))
            .children(open_with)
            .children(self.tag_editor_dialog(cx))
            .children(self.volume_unlock_dialog(cx))
            .children(self.trash_failure_dialog(cx))
            .children(self.copy_conflict_dialog(cx))
            .children(self.archive_preview_dialog(cx))
            .children(self.terminal_close_dialog(window, cx))
            .children(self.update_dialog_view(cx))
    }
}

/// 桌面入口和命令行共用路径解析。目录直接打开，同一父目录的文件在一个标签页中选中。
fn launch_targets(paths: impl Iterator<Item = PathBuf>) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut targets: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    let mut indices = HashMap::new();
    for path in paths.filter_map(|path| std::path::absolute(path).ok()) {
        let (directory, file) = match path.metadata() {
            Ok(metadata) if metadata.is_dir() => (path, None),
            Err(_) if !path.is_symlink() => continue,
            _ => {
                let Some(parent) = path.parent() else {
                    continue;
                };
                (parent.to_owned(), Some(path))
            }
        };
        // 文件和显式传入的父目录合并到首次出现的位置，避免参数顺序影响标签数量。
        let index = *indices.entry(directory.clone()).or_insert_with(|| {
            targets.push((directory, Vec::new()));
            targets.len() - 1
        });
        if let Some(file) = file {
            targets[index].1.push(file);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_accepts_relative_and_absolute_directories_in_order() -> Result<()> {
        let cwd = std::env::current_dir()?;
        let parent = cwd.parent().unwrap().to_owned();
        let paths = [PathBuf::from("."), parent.clone()];
        assert_eq!(
            launch_targets(paths.into_iter()),
            [(cwd, vec![]), (parent, vec![])]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn launch_can_reveal_a_broken_symlink() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::symlink;

        let root =
            std::env::temp_dir().join(format!("ktfm-test-launch-link-{}", std::process::id()));
        fs::create_dir_all(&root)?;
        let link = root.join("link");
        symlink(root.join("missing"), &link)?;
        let targets = launch_targets([link.clone()].into_iter());
        fs::remove_dir_all(&root)?;
        assert_eq!(targets, [(root, vec![link])]);
        Ok(())
    }

    #[test]
    fn launch_groups_files_by_parent_and_preserves_directory_arguments() -> Result<()> {
        use std::fs;

        let root = std::env::temp_dir().join(format!("ktfm-test-launch-{}", std::process::id()));
        let documents = root.join("项目资料");
        let downloads = root.join("Downloads");
        fs::create_dir_all(&documents)?;
        fs::create_dir_all(&downloads)?;
        let report = documents.join("季度 报告.pdf");
        let readme = documents.join("README");
        let image = downloads.join("截图 2026-12-28 10-30-00.png");
        let archive = downloads.join("source.tar.gz");
        for path in [&report, &readme, &image, &archive] {
            fs::write(path, [])?;
        }

        let targets = launch_targets(
            [
                report.clone(),
                root.clone(),
                documents.clone(),
                downloads.clone(),
                image.clone(),
                root.join("absent"),
                readme.clone(),
                archive.clone(),
            ]
            .into_iter(),
        );
        fs::remove_dir_all(&root)?;
        assert_eq!(
            targets,
            [
                (documents, vec![report, readme]),
                (root, vec![]),
                (downloads, vec![image, archive]),
            ]
        );
        Ok(())
    }
}
