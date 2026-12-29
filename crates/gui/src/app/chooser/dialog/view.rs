//! 选择器的工具栏、侧栏、可见行和确认页。
use super::{
    Accept, Dialog, DirectoryState, Dismiss, Location, Mode, NextRow, ParentFolder, PreviousRow,
    Row, SelectAll, ToggleHidden, home,
};
use crate::app::{
    file_icon::{entry_icon_fallback, file_icon},
    thumbnails::{ThumbnailKey, ThumbnailPriority},
};
use gpui_kit::{
    AnyElement, Focusable as _, ObjectFit, Window,
    assets::IconName,
    base::{Disableable as _, Selectable as _},
    component::{
        ActiveTheme, Icon,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        menu::{DropdownMenu, PopupMenuItem},
        scroll::ScrollableElement as _,
        v_flex,
    },
    div, img,
    prelude::*,
    px, uniform_list,
};
use std::collections::HashMap;
use sys::desktop_thumbnail::DesktopThumbnailSize;
use url::Url;

impl Dialog {
    fn update_previews(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let mut priorities = HashMap::new();
        for i in range {
            if let Some(key) = self.rows[i].thumbnail() {
                self.thumbnails
                    .request(&key, DesktopThumbnailSize::Large, self.pane, None, cx);
                priorities.insert(
                    key,
                    ThumbnailPriority {
                        visible: true,
                        order: i,
                    },
                );
            }
        }
        self.thumbnails.update_viewport(self.pane, priorities);
        self.thumbnails.pump(&[self.pane], cx);
    }

    fn list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let rows = self.rows.clone();
        let selected = self.selected.clone();
        let revision = self.revision;
        let active = cx.theme().list_active;
        let hover = cx.theme().list_hover;
        uniform_list(
            ("chooser-rows", revision),
            rows.len(),
            move |range, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if this.revision == revision {
                        this.update_previews(range.clone(), cx);
                    }
                });
                range
                    .map(|i| {
                        let row = &rows[i];
                        let owner = owner.clone();
                        h_flex()
                            .id(("file", i))
                            .h(px(32.))
                            .px_2()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected.contains(&i), |d| d.bg(active))
                            .when(!selected.contains(&i), |d| d.hover(|s| s.bg(hover)))
                            .child({
                                let image = row.thumbnail().and_then(|key| {
                                    owner
                                        .update(cx, |this, _| {
                                            this.thumbnails.cached_image(&key).upgrade()
                                        })
                                        .ok()
                                        .flatten()
                                });
                                if let Some(image) = image {
                                    img(image)
                                        .size(px(26.))
                                        .object_fit(ObjectFit::Contain)
                                        .into_any_element()
                                } else {
                                    file_icon(
                                        row.entry.kind,
                                        &row.entry.path,
                                        entry_icon_fallback(&row.entry),
                                        px(20.),
                                        window,
                                        cx,
                                    )
                                }
                            })
                            .child(
                                div()
                                    .truncate()
                                    .child(row.entry.name.to_string_lossy().into_owned()),
                            )
                            .on_click(move |e, w, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    if this.revision == revision {
                                        this.click(i, e, w, cx);
                                    }
                                });
                            })
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .w_full()
    }
}

impl Row {
    fn thumbnail(&self) -> Option<ThumbnailKey> {
        let e = &self.entry;
        if !crate::model::entry_appearance(e.kind, &e.path).2 {
            return None;
        }
        Some(ThumbnailKey::new(e)?.at_resolution(DesktopThumbnailSize::Large.pixels()))
    }
}

impl Render for Dialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.checking {
            return v_flex()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .items_center()
                .justify_center()
                .child(tr!("chooser.checking"))
                .child(
                    Button::new("cancel-check")
                        .label(tr!("task.cancel"))
                        .on_click(|_, w, _| w.remove_window()),
                )
                .into_any_element();
        }
        if self.creating || self.overwrite.is_some() {
            return self.prompt(cx);
        }
        let label = self
            .req
            .accept
            .as_deref()
            .unwrap_or_else(|| self.req.mode.label());
        let mut controls = h_flex().flex_wrap().gap_2();
        if let Some(filter) = self.req.filters.get(self.req.filter) {
            let owner = cx.weak_entity();
            let filters = self
                .req
                .filters
                .iter()
                .map(|f| f.label().to_owned())
                .collect::<Vec<_>>();
            let active = self.req.filter;
            controls = controls.child(
                Button::new("filters")
                    .label(filter.label().to_owned())
                    .icon(IconName::ChevronDown)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (index, label) in filters.iter().enumerate() {
                            let owner = owner.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label.clone())
                                    .checked(index == active)
                                    .on_click(move |_, _, cx| {
                                        let _ = owner.update(cx, |this, cx| {
                                            this.req.filter = index;
                                            this.load(cx);
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            );
        }
        for (i, choice) in self.req.choices.iter().enumerate() {
            let pairs = choice.pairs();
            let index = pairs
                .iter()
                .position(|(id, _)| *id == self.choices[i])
                .unwrap_or(0);
            let value = pairs.get(index).map_or(
                if self.choices[i] == "true" {
                    "✓"
                } else {
                    "–"
                },
                |p| p.1,
            );
            controls = controls.child(
                Button::new(("option", i))
                    .label(format!("{}  {value}", choice.label()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let pairs = this.req.choices[i].pairs();
                        this.choices[i] = if pairs.is_empty() {
                            (this.choices[i] != "true").to_string()
                        } else {
                            pairs[(index + 1) % pairs.len()].0.to_owned()
                        };
                        cx.notify();
                    })),
            );
        }
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .key_context("Chooser")
            .on_action(cx.listener(|this, _: &NextRow, w, cx| this.step(true, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousRow, w, cx| this.step(false, w, cx)))
            .on_action(cx.listener(|this, _: &Location, w, cx| {
                w.focus(&this.path.read(cx).focus_handle(cx), cx)
            }))
            .on_action(cx.listener(|this, _: &ParentFolder, w, cx| this.parent(w, cx)))
            .on_action(cx.listener(|_, _: &Dismiss, w, _| w.remove_window()))
            .on_action(cx.listener(|this, _: &Accept, w, cx| this.accept(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| {
                this.hidden = !this.hidden;
                this.load(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if this.req.mode.multiple() {
                    this.selected = (0..this.rows.len())
                        .filter(|&i| this.rows[i].folder == this.req.mode.folders())
                        .collect();
                    cx.notify();
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("home")
                            .icon(IconName::House)
                            .on_click(cx.listener(|this, _, w, cx| this.navigate(home(), w, cx))),
                    )
                    .child(
                        Button::new("parent")
                            .icon(IconName::ArrowUp)
                            .disabled(self.folder.parent().is_none())
                            .on_click(cx.listener(|this, _, w, cx| this.parent(w, cx))),
                    )
                    .child(div().flex_1().child(Input::new(&self.path)))
                    .child(
                        Button::new("new-folder")
                            .icon(IconName::FolderPlus)
                            .label(tr!("chooser.new_folder"))
                            .disabled(self.state != DirectoryState::Ready)
                            .on_click(cx.listener(|this, _, w, cx| {
                                if this.path.read(cx).value().as_str()
                                    != this.folder.to_string_lossy()
                                {
                                    this.enter_path(w, cx);
                                    return;
                                }
                                this.creating = true;
                                this.error = None;
                                this.create_input
                                    .update(cx, |input, cx| input.set_value("", w, cx));
                                w.focus(&this.create_input.read(cx).focus_handle(cx), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("hidden")
                            .label(tr!("chooser.hidden"))
                            .selected(self.hidden)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hidden = !this.hidden;
                                this.load(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .items_stretch()
                    .when(!self.places.is_empty(), |d| d.child(self.sidebar(cx)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_h_0()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded_md()
                            .p_1()
                            .when(self.rows.is_empty(), |d| {
                                d.child(if self.state == DirectoryState::Loading {
                                    tr!("chooser.loading")
                                } else {
                                    tr!("browser.no_matches")
                                })
                            })
                            .child(self.list(cx)),
                    ),
            )
            .when(matches!(self.req.mode, Mode::Save(_)), |d| {
                d.child(Input::new(&self.name))
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(cx.theme().danger).child(e))
            })
            .child(controls)
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        div().flex_1().truncate().child(match &self.req.mode {
                            Mode::Batch(names) => names
                                .iter()
                                .map(|n| n.to_string_lossy())
                                .collect::<Vec<_>>()
                                .join(", "),
                            _ => self
                                .selected
                                .iter()
                                .filter_map(|&i| self.rows[i].entry.path.file_name())
                                .map(|n| n.to_string_lossy())
                                .collect::<Vec<_>>()
                                .join(", "),
                        }),
                    )
                    .child(
                        Button::new("cancel")
                            .label(tr!("task.cancel"))
                            .on_click(|_, w, _| w.remove_window()),
                    )
                    .child(
                        Button::new("accept")
                            .primary()
                            .label(label.to_owned())
                            .disabled(self.state == DirectoryState::Loading)
                            .on_click(cx.listener(|this, _, w, cx| this.accept(w, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Dialog {
    fn sidebar(&self, cx: &Context<Self>) -> AnyElement {
        let active = cx.theme().list_active;
        let hover = cx.theme().list_hover;
        let title = cx.theme().muted_foreground;
        v_flex()
            .w(px(166.))
            .flex_shrink_0()
            .gap_1()
            .p_1()
            .bg(cx.theme().sidebar)
            .rounded_md()
            .child(
                div()
                    .text_sm()
                    .text_color(title)
                    .p_1()
                    .child(tr!("chooser.places")),
            )
            .children(self.places.iter().enumerate().map(|(i, (label, path))| {
                let path = path.clone();
                h_flex()
                    .id(("place", i))
                    .w_full()
                    .gap_2()
                    .p_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(path == self.folder, |d| d.bg(active))
                    .hover(|d| d.bg(hover))
                    .child(Icon::new(IconName::Folder))
                    .child(div().truncate().child(label.clone()))
                    .on_click(cx.listener(move |this, _, w, cx| this.navigate(path.clone(), w, cx)))
            }))
            .overflow_y_scrollbar()
            .into_any_element()
    }

    fn back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.overwrite = None;
        self.creating = false;
        self.error = None;
        w.focus(&self.focus, cx);
        cx.notify();
    }

    fn prompt(&self, cx: &Context<Self>) -> AnyElement {
        let mut panel = v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context("Chooser")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Dismiss, w, cx| this.back(w, cx)));
        if let Some(targets) = &self.overwrite {
            panel = panel.child(tr!("chooser.replace_warning")).child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .children(targets.conflicts.iter().map(|(path, _)| {
                        let name = path
                            .to_str()
                            .filter(|s| !s.chars().any(char::is_control))
                            .map_or_else(
                                || Url::from_file_path(path).map_or_default(String::from),
                                str::to_owned,
                            );
                        div().w_full().child(name)
                    }))
                    .overflow_y_scrollbar(),
            );
        } else {
            panel = panel
                .child(tr!("chooser.new_folder"))
                .child(self.folder.to_string_lossy().into_owned())
                .child(Input::new(&self.create_input))
                .when_some(self.error.clone(), |d, e| {
                    d.child(div().text_color(cx.theme().danger).child(e))
                });
        }
        panel
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("back")
                            .label(tr!("task.cancel"))
                            .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
                    )
                    .child(
                        Button::new("confirm")
                            .primary()
                            .label(if self.creating {
                                tr!("chooser.create")
                            } else {
                                tr!("chooser.replace")
                            })
                            .on_click(cx.listener(|this, _, w, cx| {
                                if this.creating {
                                    this.create_folder(w, cx);
                                } else {
                                    this.accept(w, cx);
                                }
                            })),
                    ),
            )
            .into_any_element()
    }
}
