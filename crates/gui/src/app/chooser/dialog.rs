//! 每个选择窗口独立持有选择状态、请求通道和可取消的目录任务。
mod view;

use super::{
    Reply, Request,
    model::{self, Mode, Row},
};
use crate::app::thumbnails::{ThumbnailHost, Thumbnails};
use ashpd::{Uri, desktop::file_chooser::SelectedFiles};
use gpui_kit::{
    App, AppContext, ClickEvent, Entity, FocusHandle, KeyBinding, ScrollStrategy,
    UniformListScrollHandle, Window, actions,
    component::input::{InputEvent, InputState},
    prelude::*,
};
use settings::config::general::ThemePreference;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use url::Url;
use uuid::Uuid;

actions!(
    chooser,
    [
        Dismiss,
        Accept,
        SelectAll,
        ToggleHidden,
        NextRow,
        PreviousRow,
        Location,
        ParentFolder
    ]
);
pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", NextRow, Some("Chooser")),
        KeyBinding::new("up", PreviousRow, Some("Chooser")),
        KeyBinding::new("alt-up", ParentFolder, Some("Chooser")),
        KeyBinding::new("ctrl-l", Location, Some("Chooser")),
        KeyBinding::new("escape", Dismiss, Some("Chooser")),
        KeyBinding::new("enter", Accept, Some("Chooser")),
        KeyBinding::new("ctrl-a", SelectAll, Some("Chooser")),
        KeyBinding::new("ctrl-h", ToggleHidden, Some("Chooser")),
    ]);
}

#[derive(PartialEq, Eq)]
enum DirectoryState {
    Loading,
    Ready,
    Failed,
}

pub struct Dialog {
    req: Request,
    reply: Reply,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    folder: PathBuf,
    path: Entity<InputState>,
    name: Entity<InputState>,
    rows: Arc<[Row]>,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    choices: Vec<String>,
    hidden: bool,
    state: DirectoryState,
    revision: u64,
    error: Option<String>,
    overwrite: Option<model::Targets>,
    cancel: Arc<AtomicBool>,
    checking: bool,
    creating: bool,
    create_input: Entity<InputState>,
    places: Vec<(String, PathBuf)>,
    raw_name: Option<PathBuf>,
    _parent: Option<super::parent::Parent>,
    pane: Uuid,
    thumbnails: Thumbnails,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.reply.close();
    }
}

fn home() -> PathBuf {
    crate::model::home_directory().unwrap_or_else(|| PathBuf::from("/"))
}

impl ThumbnailHost for Dialog {
    fn thumbnail_cache(&mut self) -> &mut Thumbnails {
        &mut self.thumbnails
    }
    fn thumbnail_panes(&self) -> Vec<Uuid> {
        vec![self.pane]
    }
    fn thumbnail_ready(cx: &mut Context<Self>) {
        cx.notify();
    }
}

impl Dialog {
    pub fn new(
        req: Request,
        reply: Reply,
        desktop: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = if req.title.is_empty() {
            req.mode.label()
        } else {
            &req.title
        };
        w.set_window_title(&format!("ktfm — {title}"));
        let parent =
            req.parent
                .as_ref()
                .and_then(|p| match super::parent::attach(w, p, req.modal) {
                    Ok(guard) => guard,
                    Err(error) => {
                        tracing::warn!(%error,"无法关联文件选择器父窗口");
                        None
                    }
                });
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.observe_window_appearance(w, |_, w, cx| {
            let theme = cx.global::<super::ThemeSetting>().0;
            if theme == ThemePreference::System {
                crate::style::apply_theme(theme, w.appearance(), cx);
            }
        })
        .detach();
        let folder = req
            .folder
            .clone()
            .filter(|p| p.is_absolute())
            .unwrap_or_else(home);
        let path = cx
            .new(|cx| InputState::new(w, cx).default_value(folder.to_string_lossy().into_owned()));
        let raw_name = match &req.mode {
            Mode::Save(path) => Some(path.clone()),
            _ => None,
        };
        let initial = raw_name
            .as_deref()
            .map_or_default(|p| p.to_string_lossy().into_owned());
        let create_input = cx.new(|cx| crate::i18n::input("chooser.folder_name", w, cx));
        cx.subscribe_in(&create_input, w, |this: &mut Self, _, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create_folder(w, cx);
            }
        })
        .detach();
        let work = cx.background_spawn(async { model::places() });
        cx.spawn(async move |owner, cx| {
            let places = work.await;
            let _ = owner.update(cx, |this, cx| {
                this.places = places;
                cx.notify();
            });
        })
        .detach();
        let name =
            cx.new(|cx| crate::i18n::input("chooser.filename", w, cx).default_value(initial));
        // 保存时直接输入文件名，预先选中主文件名以便整体替换。
        if matches!(req.mode, Mode::Save(_)) {
            name.update(cx, |input, cx| {
                let stem = model::stem_len(input.value().as_str());
                input.focus(w, cx);
                input.set_selected_range(0..stem, cx);
            });
        }
        cx.subscribe_in(&path, w, |this: &mut Self, _, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.enter_path(w, cx);
            }
        })
        .detach();
        cx.subscribe_in(&name, w, |this: &mut Self, _, event, w, cx| {
            if matches!(event, InputEvent::Change) {
                if this
                    .raw_name
                    .as_ref()
                    .is_some_and(|n| n.to_string_lossy() != this.name.read(cx).value().as_str())
                {
                    this.raw_name = None;
                }
                if this.raw_name.is_none() || this.selected.iter().any(|&i| this.rows[i].folder) {
                    this.selected.clear();
                    this.anchor = None;
                }
                this.overwrite = None;
                this.error = None;
                cx.notify();
            }
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.accept(w, cx);
            }
        })
        .detach();
        let choices = req
            .choices
            .iter()
            .map(|choice| {
                let pairs = choice.pairs();
                let initial = choice.initial_selection();
                if pairs.is_empty() {
                    (initial == "true").to_string()
                } else {
                    pairs
                        .iter()
                        .find(|(id, _)| *id == initial)
                        .unwrap_or(&pairs[0])
                        .0
                        .to_owned()
                }
            })
            .collect();
        let mut dialog = Self {
            _parent: parent,
            raw_name,
            create_input,
            places: Vec::new(),
            cancel: Arc::default(),
            checking: false,

            creating: false,
            pane: Uuid::new_v4(),
            thumbnails: Thumbnails::new(desktop),
            req,
            reply,
            focus,
            scroll: UniformListScrollHandle::new(),
            folder,
            path,
            name,
            rows: Arc::default(),
            selected: BTreeSet::new(),
            anchor: None,
            choices,
            hidden: false,
            state: DirectoryState::Loading,
            revision: 0,
            error: None,
            overwrite: None,
        };
        dialog.load(cx);
        dialog
    }

    fn navigate(&mut self, dir: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.folder = dir;
        self.path.update(cx, |input, cx| {
            input.set_value(self.folder.to_string_lossy().into_owned(), w, cx)
        });
        // 保存时切换目录后继续编辑文件名。
        if matches!(self.req.mode, Mode::Save(_)) {
            self.name.update(cx, |input, cx| input.focus(w, cx));
        } else {
            w.focus(&self.focus, cx);
        }
        self.load(cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.selected.clear();
        self.anchor = None;
        self.error = None;
        self.overwrite = None;
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        let cancelled = self.cancel.clone();

        self.thumbnails.release_pane(self.pane);
        self.scroll = UniformListScrollHandle::new();
        self.rows = Arc::default();
        self.state = DirectoryState::Loading;
        self.revision += 1;
        let revision = self.revision;
        let dir = self.folder.clone();
        let hidden = self.hidden;
        let folders = self.req.mode.folders();
        let filter = self.req.filters.get(self.req.filter).cloned();
        let work = cx.background_spawn(async move {
            model::list(&dir, hidden, folders, filter.as_ref(), &cancelled)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.revision != revision {
                    return;
                }
                this.state = DirectoryState::Failed;
                match result {
                    Ok(rows) => {
                        this.state = DirectoryState::Ready;
                        this.rows = rows.into();
                    }
                    Err(error) => this.error = Some(crate::i18n::file_error(&error)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn enter_path(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let input = self.path.read(cx).value();
        let dir = model::resolve(input.as_str(), &self.folder, &home());
        self.navigate(dir, w, cx);
    }

    fn parent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = self.folder.parent() {
            self.navigate(dir.to_owned(), w, cx);
        }
    }

    fn step(&mut self, forward: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() - 1;
        let i = match (self.anchor, forward) {
            (Some(i), true) => (i + 1).min(last),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.selected = BTreeSet::from([i]);
        self.anchor = Some(i);
        self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        w.focus(&self.focus, cx);
        self.select_name(i, w, cx);
        cx.notify();
    }

    fn select_name(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.overwrite = None;
        let row = &self.rows[i];
        if !row.folder && matches!(self.req.mode, Mode::Save(_)) {
            let name = row.entry.name.to_string_lossy().into_owned();
            self.raw_name = Some(PathBuf::from(&row.entry.name));
            self.name
                .update(cx, |input, cx| input.set_value(name, w, cx));
        }
    }

    fn click(&mut self, i: usize, event: &ClickEvent, w: &mut Window, cx: &mut Context<Self>) {
        let row = &self.rows[i];
        if row.folder && event.click_count() == 2 {
            self.navigate(row.entry.path.clone(), w, cx);
            return;
        }
        w.focus(&self.focus, cx);
        let mods = event.modifiers();
        if self.req.mode.multiple()
            && mods.shift
            && let Some(anchor) = self.anchor
        {
            self.selected = (anchor.min(i)..=anchor.max(i))
                .filter(|&j| self.rows[j].folder == self.req.mode.folders())
                .collect();
        } else {
            if !self.req.mode.multiple() || !mods.control {
                self.selected.clear();
            }
            if !self.selected.insert(i) {
                self.selected.remove(&i);
            }
            self.anchor = Some(i);
        }
        let open_file = !row.folder && event.click_count() == 2 && !event.modifiers().control;
        self.select_name(i, w, cx);
        if open_file {
            self.accept(w, cx);
        }
        cx.notify();
    }

    fn create_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.creating || self.checking {
            return;
        }
        let name = PathBuf::from(self.create_input.read(cx).value().as_str());
        if !model::valid_name(&name) {
            self.error = Some(tr!("chooser.invalid").into());
            cx.notify();
            return;
        }
        let path = self.folder.join(name);
        self.checking = true;
        cx.notify();
        let work = cx.background_spawn(async move { std::fs::create_dir(&path).map(|()| path) });
        cx.spawn_in(w, async move |owner, cx| {
            let result = work.await;
            let _ = owner.update_in(cx, |this, w, cx| {
                this.checking = false;
                match result {
                    Ok(dir) => {
                        this.creating = false;
                        this.navigate(dir, w, cx);
                    }
                    Err(error) => {
                        this.error = Some(crate::i18n::file_error(&error));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn accept(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.state == DirectoryState::Loading || self.checking {
            return;
        }
        if self.path.read(cx).value().as_str() != self.folder.to_string_lossy() {
            self.enter_path(w, cx);
            return;
        }
        if self.state != DirectoryState::Ready {
            return;
        }
        if !self.req.mode.folders()
            && self.selected.len() == 1
            && let Some(&i) = self.selected.first()
            && self.rows[i].folder
        {
            self.navigate(self.rows[i].entry.path.clone(), w, cx);
            return;
        }
        let mut folder = self.folder.clone();
        let mode = if matches!(self.req.mode, Mode::Save(_)) {
            let name = match self.raw_name.clone() {
                Some(name) => name,
                None => {
                    let typed = self.name.read(cx).value();
                    let typed = typed.as_str();
                    // 文件名框里可以写路径：以 `/` 结尾时进入该目录，否则拆成目录和文件名。
                    if typed.contains('/') || typed == "~" {
                        let full = model::resolve(typed, &self.folder, &home());
                        if typed.ends_with('/') || typed == "~" {
                            self.name.update(cx, |input, cx| input.set_value("", w, cx));
                            self.navigate(full, w, cx);
                            return;
                        }
                        match (full.parent(), full.file_name()) {
                            (Some(dir), Some(name)) => {
                                dir.clone_into(&mut folder);
                                PathBuf::from(name)
                            }
                            _ => full,
                        }
                    } else {
                        typed.into()
                    }
                }
            };
            Mode::Save(name)
        } else {
            if self.selected.is_empty()
                && matches!(
                    self.req.mode,
                    Mode::Open {
                        directory: false,
                        ..
                    }
                )
            {
                self.error = Some(tr!("chooser.nothing_selected").into());
                cx.notify();
                return;
            }
            self.req.mode.clone()
        };
        let rows = self.rows.clone();
        let indices = self.selected.clone();
        let cancelled = self.cancel.clone();
        self.checking = true;
        self.error = None;
        cx.notify();
        let work = cx.background_spawn(async move {
            let selected = indices
                .iter()
                .map(|&i| rows[i].entry.path.clone())
                .collect();
            let targets = model::validate(&mode, &folder, selected, &cancelled)?;
            let mut result = SelectedFiles::default();
            for path in &targets.paths {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                result = result.uri(Uri::parse(Url::from_file_path(path).ok()?.as_str()).ok()?);
            }
            Some((targets, result))
        });
        cx.spawn_in(w, async move |owner, cx| {
            let checked = work.await;
            let _ = owner.update_in(cx, |this, w, cx| {
                this.checking = false;
                cx.notify();
                let Some((targets, mut result)) = checked else {
                    this.overwrite = None;
                    this.error = Some(tr!("chooser.invalid").into());
                    return;
                };
                // 二次确认时重新比对目标和文件身份，避免覆盖等待期间新出现的文件。
                if !targets.conflicts.is_empty() && this.overwrite.as_ref() != Some(&targets) {
                    this.overwrite = Some(targets);
                    w.focus(&this.focus, cx);
                    return;
                }
                result = result.current_filter(this.req.filters.get(this.req.filter).cloned());
                for (choice, value) in this.req.choices.iter().zip(&this.choices) {
                    result = result.choice(choice.id(), value);
                }
                let _ = this.reply.try_send(result);
                w.remove_window();
            });
        })
        .detach();
    }
}
