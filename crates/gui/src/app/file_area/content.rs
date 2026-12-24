use super::App;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{HighlightStyle, StyledText, div};

impl App {
    pub(super) fn content_preview(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let browser = &self.pane().browser;
        if !browser.search_options.content() || !self.recursive_search() {
            return None;
        }
        let file = browser.single_selected_entry()?;
        let lines = browser.snapshot()?.previews.get(&file.path)?;
        let theme = cx.theme();
        let style = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.25)),
            ..Default::default()
        };
        let hover = theme.list_hover;
        let muted = theme.muted_foreground;
        Some(
            v_flex()
                .min_w_0()
                .border_t_1()
                .border_color(theme.border)
                .p_1()
                .text_sm()
                .children(lines.iter().enumerate().map(|(index, line)| {
                    let number = line.number;
                    let path = file.path.clone();
                    h_flex()
                        .id(("match-line", index))
                        .gap_2()
                        .px_2()
                        .min_w_0()
                        .cursor_pointer()
                        .tooltip(|window, cx| {
                            Tooltip::new(tr!("view.go_to_this_line_in_editor")).build(window, cx)
                        })
                        .hover(move |s| s.bg(hover))
                        .child(
                            div()
                                .text_color(muted)
                                .child(tr!("view.line", number = number)),
                        )
                        .child(
                            div().min_w_0().flex_1().truncate().child(
                                StyledText::new(line.text.clone())
                                    .with_highlights([(line.highlight.clone(), style)]),
                            ),
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let path = path.clone();
                            let open = cx.background_spawn(async move {
                                sys::scripts::open_at_line(&path, number).await
                            });
                            cx.spawn(async move |owner, cx| {
                                if let Err(error) = open.await {
                                    let _ = owner.update(cx, |app, cx| {
                                        app.show_file_operation_notice(error.to_string(), true, cx)
                                    });
                                }
                            })
                            .detach();
                        }))
                })),
        )
    }
}
