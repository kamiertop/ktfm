use gpui_kit::base::{Disableable as _, StyledExt as _};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{ActiveTheme, IndexPath, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, SharedString, TextSystem, Window, div, px, rems};
use settings::config::font::{DEFAULT_TEXT_SIZE, FontConfig, TEXT_SIZES};
use settings::config::general::ThemePreference;

use super::{Preferences, preference_choice, preference_row, preference_segments};
use crate::app::embed_terminal::default_terminal_font_family;
use crate::style::{default_interface_font, font_families};

#[derive(Clone)]
struct Choice<T> {
    title: SharedString,
    value: T,
}

impl<T: Clone + PartialEq> SelectItem for Choice<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &T {
        &self.value
    }
}

type Choices<T> = SearchableVec<Choice<T>>;
type Picker<T> = Entity<SelectState<Choices<T>>>;

#[derive(Default)]
struct InstalledFonts {
    interface: &'static [String],
    monospace: Vec<String>,
}

impl InstalledFonts {
    fn read(text: &TextSystem) -> Self {
        let interface = font_families(text);
        let mono = system_monospace();
        let monospace = interface
            .iter()
            .filter(|name| mono.iter().any(|mono| mono.eq_ignore_ascii_case(name)))
            .cloned()
            .collect();
        Self {
            interface,
            monospace,
        }
    }
}

#[cfg(target_os = "linux")]
fn system_monospace() -> Vec<String> {
    std::process::Command::new("fc-list")
        .args(["--format=%{family[0]}\t%{spacing}\n"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map_or_else(fallback_monospace, |output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let (family, spacing) = line.split_once('\t')?;
                    matches!(spacing.trim(), "100" | "110").then(|| family.trim().to_owned())
                })
                .collect()
        })
}

#[cfg(not(target_os = "linux"))]
fn system_monospace() -> Vec<String> {
    fallback_monospace()
}

fn fallback_monospace() -> Vec<String> {
    [
        "Adwaita Mono",
        "Cascadia Mono",
        "Consolas",
        "Courier New",
        "DejaVu Sans Mono",
        "Fira Code",
        "JetBrains Mono",
        "Liberation Mono",
        "Menlo",
        "Monaco",
        "Noto Sans Mono",
        "Source Code Pro",
        "Ubuntu Mono",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn family_choices(families: &[String], chosen: &str, default: &str) -> Vec<Choice<String>> {
    let mut choices = vec![Choice {
        title: if default.is_empty() || default.starts_with('.') {
            "系统默认".into()
        } else {
            format!("系统默认 · {default}").into()
        },
        value: String::new(),
    }];
    choices.extend(families.iter().map(|family| Choice {
        title: family.clone().into(),
        value: family.clone(),
    }));
    // 已卸载的字体仍显示为已保存的选项，用户可以直接切回默认。
    if !choices.iter().any(|item| item.value == chosen) {
        choices.push(Choice {
            title: chosen.to_owned().into(),
            value: chosen.to_owned(),
        });
    }
    choices
}

fn picker<T: Clone + PartialEq + 'static>(
    items: Vec<Choice<T>>,
    chosen: &T,
    searchable: bool,
    window: &mut Window,
    cx: &mut Context<Preferences>,
    update: impl Fn(&mut FontConfig, T) + 'static,
) -> Picker<T> {
    let selected = items
        .iter()
        .position(|item| &item.value == chosen)
        .map(IndexPath::new);
    let control = cx.new(|cx| {
        SelectState::new(Choices::new(items), selected, window, cx).searchable(searchable)
    });
    cx.subscribe_in(&control, window, move |this, _, event, window, cx| {
        if let SelectEvent::Confirm(Some(value)) = event {
            this.change(window, cx, |draft| update(&mut draft.fonts, value.clone()));
        }
    })
    .detach();
    control
}

pub(super) struct FontControls {
    interface: Picker<String>,
    monospace: Picker<String>,
    text_size: Picker<u16>,
    installed: InstalledFonts,
    default_interface: SharedString,
    default_monospace: SharedString,
    requested: bool,
}

impl FontControls {
    pub(super) fn new(
        fonts: &FontConfig,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) -> Self {
        let default_interface = default_interface_font(cx);
        let default_monospace: SharedString = default_terminal_font_family(cx).to_owned().into();
        Self {
            interface: picker(
                family_choices(&[], &fonts.interface, &default_interface),
                &fonts.interface,
                true,
                window,
                cx,
                |fonts, value| fonts.interface = value,
            ),
            monospace: picker(
                family_choices(&[], &fonts.monospace, &default_monospace),
                &fonts.monospace,
                true,
                window,
                cx,
                |fonts, value| fonts.monospace = value,
            ),
            text_size: picker(
                TEXT_SIZES
                    .into_iter()
                    .map(|value| Choice {
                        title: if value == DEFAULT_TEXT_SIZE {
                            format!("{value} px（默认）").into()
                        } else {
                            format!("{value} px").into()
                        },
                        value,
                    })
                    .collect(),
                &fonts.resolved_text_size(),
                false,
                window,
                cx,
                |fonts, value| fonts.text_size = value,
            ),
            installed: InstalledFonts::default(),
            requested: false,
            default_interface,
            default_monospace,
        }
    }

    fn sync_families(
        &self,
        fonts: &FontConfig,
        refresh: bool,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) {
        for (picker, families, family, default) in [
            (
                &self.interface,
                self.installed.interface,
                &fonts.interface,
                &self.default_interface,
            ),
            (
                &self.monospace,
                self.installed.monospace.as_slice(),
                &fonts.monospace,
                &self.default_monospace,
            ),
        ] {
            if refresh || picker.read(cx).selected_value() != Some(family) {
                picker.update(cx, |picker, cx| {
                    picker.set_items(
                        Choices::new(family_choices(families, family, default)),
                        window,
                        cx,
                    );
                    picker.set_selected_value(family, window, cx);
                });
            }
        }
    }

    pub(super) fn sync(
        &self,
        fonts: &FontConfig,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) {
        self.sync_families(fonts, false, window, cx);
        let size = fonts.resolved_text_size();
        if self.text_size.read(cx).selected_value() != Some(&size) {
            self.text_size.update(cx, |picker, cx| {
                picker.set_selected_value(&size, window, cx)
            });
        }
    }
}

impl Preferences {
    pub(super) fn load_font_choices(&mut self, cx: &mut Context<Self>) {
        if self.font_controls.requested {
            return;
        }
        self.font_controls.requested = true;
        let text = cx.text_system().clone();
        let load = cx.background_spawn(async move { InstalledFonts::read(&text) });
        cx.spawn(async move |view, cx| {
            let installed = load.await;
            let _ = view.update_in(cx, |this, window, cx| {
                let controls = &mut this.font_controls;
                controls.installed = installed;
                controls.sync_families(&this.draft.fonts, true, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn appearance_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let font_row = |label, picker| {
            preference_row(
                label,
                div().w(px(228.)).min_w_0().child(
                    Select::new(picker)
                        .accessibility_label(label)
                        .search_placeholder("搜索字体")
                        .disabled(self.busy()),
                ),
            )
        };
        v_flex()
            .gap_4()
            .child(preference_row(
                "主题",
                preference_segments(
                    cx,
                    [
                        (ThemePreference::System, "系统"),
                        (ThemePreference::Light, "明亮"),
                        (ThemePreference::Dark, "黑暗"),
                    ]
                    .into_iter()
                    .map(|(theme, label)| {
                        preference_choice(label, label, self.draft.theme == theme, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.theme = theme);
                            }))
                    }),
                ),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    .px_4()
                    .py_3()
                    .child(div().font_semibold().child("字体"))
                    .child(font_row("界面字体", &self.font_controls.interface))
                    .child(font_row("等宽字体", &self.font_controls.monospace))
                    .child(preference_row(
                        "界面字号",
                        div().w(rems(9.)).child(
                            Select::new(&self.font_controls.text_size)
                                .accessibility_label("界面字号")
                                .menu_width(rems(9.))
                                .disabled(self.busy()),
                        ),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::family_choices;

    #[test]
    fn font_choices_keep_system_default_and_an_uninstalled_selection() {
        let choices = family_choices(
            &["Adwaita Sans".into()],
            "Previously installed",
            "Adwaita Sans",
        );
        assert_eq!(choices[0].title.as_ref(), "系统默认 · Adwaita Sans");
        let values: Vec<_> = choices.iter().map(|item| item.value.as_str()).collect();
        assert_eq!(values, ["", "Adwaita Sans", "Previously installed"]);
        assert_eq!(
            family_choices(&["Adwaita Sans".into()], "Adwaita Sans", "Adwaita Sans").len(),
            2
        );
    }
}
