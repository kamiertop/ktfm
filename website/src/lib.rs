#![cfg(target_arch = "wasm32")]

use gpui_kit::{
    AppContext, Application, Div, FontWeight, MouseButton, Stateful, TaskExt, Window,
    WindowOptions, div, platform, prelude::*, px, rgb, web,
};
use std::{borrow::Cow, rc::Rc};

const FOLDERS: [&str; 6] = [
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Projects",
    "Videos",
];
const FILES: [[&str; 3]; 6] = [
    ["Notes.md", "Resume.pdf", "Budget.csv"],
    ["ktfm.zip", "Setup.sh", "Manual.pdf"],
    ["Forest.jpg", "Ocean.png", "City.jpg"],
    ["Dawn.flac", "Night.wav", "Rain.mp3"],
    ["Cargo.toml", "README.md", "main.rs"],
    ["HomePage.mp4", "Intro.mov", "Walk.webm"],
];

struct HomePage {
    paths: [Option<usize>; 2],
    active: usize,
    split: bool,
}

fn row() -> Div {
    div().flex().items_center()
}
fn button(title: &'static str, active: bool) -> Div {
    row()
        .justify_center()
        .rounded_md()
        .px_3()
        .h_9()
        .cursor_pointer()
        .bg(rgb(if active { 0xdbeafe } else { 0xf1f5f9 }))
        .text_color(rgb(if active { 0x185cc0 } else { 0x42536b }))
        .hover(|s| s.bg(rgb(0xcadfff)))
        .child(title)
}

impl HomePage {
    fn pane(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let path = self.paths[i];
        let mut contents = div().flex().flex_wrap().p_4().gap_2();
        if let Some(folder) = path {
            for name in FILES[folder] {
                contents = contents.child(
                    row()
                        .w_full()
                        .p_3()
                        .gap_3()
                        .border_b_1()
                        .border_color(rgb(0xe7edf5))
                        .child(div().w_4().h_5().rounded_sm().bg(rgb(0xb7cce9)))
                        .child(name),
                );
            }
        } else {
            for (n, name) in FOLDERS.into_iter().enumerate() {
                contents = contents.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .w(px(112.))
                        .h(px(108.))
                        .rounded_lg()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0xeff6ff)))
                        .id(("folder", i * 6 + n))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.active = i;
                            this.paths[i] = Some(n);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .child(div().w_7().h_2().bg(rgb(0x3884de)).rounded_t_md())
                                .child(
                                    div()
                                        .w_16()
                                        .h_11()
                                        .rounded_md()
                                        .rounded_tl_none()
                                        .border_t_4()
                                        .border_color(rgb(0x3884de))
                                        .bg(rgb(0x93c5fd)),
                                ),
                        )
                        .child(name),
                );
            }
        }
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_l_1()
            .border_color(rgb(0xdde6f1))
            .overflow_hidden()
            .child(
                div()
                    .size_full()
                    .id(("pane", i))
                    .overflow_y_scroll()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.active = i;
                            cx.notify();
                        }),
                    )
                    .child(
                        row()
                            .m_3()
                            .p_1()
                            .gap_2()
                            .border_1()
                            .rounded_lg()
                            .border_color(rgb(if i == self.active { 0x488ff4 } else { 0xdee6ef }))
                            .child(button("Home", false).id(("home", i)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.paths[i] = None;
                                    cx.notify();
                                },
                            )))
                            .child(path.map_or_else(String::new, |n| format!("/  {}", FOLDERS[n]))),
                    )
                    .child(contents),
            )
    }
}

const BLUE: u32 = 0x245cde;
const MUTED: u32 = 0x52637d;
const REPO: &str = "https://github.com/kamiertop/ktfm";

fn link(label: &'static str, url: &'static str) -> Stateful<Div> {
    div()
        .id(label)
        .cursor_pointer()
        .text_color(rgb(MUTED))
        .hover(|s| s.text_color(rgb(BLUE)))
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(label)
}

impl Render for HomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let narrow = width < 680.;
        let page = (width - if narrow { 28. } else { 80. }).min(1060.);
        let split = self.split && !narrow;
        let header = row()
            .h_16()
            .gap_5()
            .border_b_1()
            .border_color(rgb(0xd6dfed))
            .child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .child(div().w_3().h_1().bg(rgb(BLUE)).rounded_t_sm())
                            .child(
                                div()
                                    .w_7()
                                    .h_5()
                                    .rounded_sm()
                                    .rounded_tl_none()
                                    .bg(rgb(BLUE))
                                    .child(div().mt_1().ml_3().w_1().h_3().bg(rgb(0xffffff))),
                            ),
                    )
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).child("ktfm")),
            )
            .child(div().flex_1())
            .child(link("使用文档", "https://github.com/kamiertop/ktfm#readme"))
            .child(link("GitHub ↗", REPO));

        let hero=div().flex().flex_col().items_center().py_10().gap_4()
        .child(row().gap_2().text_sm().text_color(rgb(BLUE))
            .child(div().size_2().rounded_full().bg(rgb(BLUE))).child("LINUX   /   RUST + GPUI"))
        .child(row().text_size(px((page/11.).min(56.))).font_weight(FontWeight::BOLD)
            .child("多目录操作，").child(div().text_color(rgb(BLUE)).child("一目了然")))
        .child(div().w_full().text_center().text_color(rgb(MUTED)).text_size(px(if narrow {15.} else {18.}))
            .child("ktfm 是一款 Linux 文件管理器。每个标签页都能独立分栏，最多同时查看六个目录。"))
        .child(row().mt_2().gap_3()
            .child(link("Linux 构建指南","https://github.com/kamiertop/ktfm#linux-构建")
                .px_5().py_3().rounded_lg().bg(rgb(BLUE)).text_color(rgb(0xffffff))
                .hover(|s|s.bg(rgb(0x1748bf)).text_color(rgb(0xffffff))))
            .child(link("查看源码",REPO).px_5().py_3().rounded_lg().border_1().border_color(rgb(0xcbd6ea)).bg(rgb(0xffffff))));
        let demo = div()
            .rounded_xl()
            .shadow_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0xc7d4ea))
            .bg(rgb(0xffffff))
            .child(
                row()
                    .h_12()
                    .px_4()
                    .gap_2()
                    .bg(rgb(0xe6edfa))
                    .children(
                        [0xfa786a, 0xeeb849, 0x48bc88]
                            .map(|c| div().size_3().rounded_full().bg(rgb(c))),
                    )
                    .child(div().ml_2().text_sm().child("ktfm   /   交互演示"))
                    .child(div().flex_1())
                    .when(!narrow, |el| {
                        el.child(
                            button(
                                if split {
                                    "合并分栏"
                                } else {
                                    "左右分栏"
                                },
                                false,
                            )
                            .id("split")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.split = !this.split;
                                this.active = 0;
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(
                row()
                    .h(px(if (652.0..768.0).contains(&page) {
                        450.
                    } else {
                        344.
                    }))
                    .child(self.pane(0, cx))
                    .when(split, |el| el.child(self.pane(1, cx))),
            );
        let features = [
            (
                "01   /   标签与分栏",
                "为每项工作保留一组目录。恢复会话时，布局和当前窗格也会一起回来。",
            ),
            (
                "02   /   内容搜索",
                "按 Ctrl+F 打开搜索，再按 Tab 切到内容搜索。只记得文件里的一句话也能找。",
            ),
            (
                "03   /   内置终端",
                "在文件管理器里运行命令，浏览目录和处理文件时少切一次窗口。",
            ),
        ];
        div()
            .size_full()
            .font_family("IBM Plex Sans")
            .text_size(px(15.))
            .bg(rgb(0xf4f7fd))
            .text_color(rgb(0x142340))
            .id("page")
            .overflow_y_scroll()
            .child(
                div()
                    .w(px(page))
                    .mx_auto()
                    .pb_10()
                    .child(header)
                    .child(hero)
                    .child(demo)
                    .child(
                        div()
                            .mt_5()
                            .text_sm()
                            .w_full()
                            .text_center()
                            .text_color(rgb(MUTED))
                            .child("点击文件夹试试，再点 Home 返回。演示仅使用示例文件。"),
                    )
                    .child(
                        div()
                            .mt_10()
                            .flex()
                            .gap_6()
                            .when(narrow, Styled::flex_col)
                            .children(features.map(|(title, desc)| {
                                div()
                                    .when(!narrow, |el| el.flex_1().min_w_0())
                                    .border_t_1()
                                    .border_color(rgb(0xcdd9ef))
                                    .pt_5()
                                    .child(div().text_color(rgb(BLUE)).text_lg().child(title))
                                    .child(
                                        div()
                                            .mt_3()
                                            .line_height(px(26.))
                                            .text_color(rgb(MUTED))
                                            .child(desc),
                                    )
                            })),
                    ),
            )
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    platform::web_init();
    Application::with_platform(Rc::new(
        web::WebPlatform::new_with_backend_and_font_fallback(
            false,
            web::WebBackendPreference::Auto,
            web::CanvasFontFallback::EmojiAndCjk,
        ),
    ))
    .run(|cx| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(
                "../IBMPlexSans-Regular.ttf"
            ))])
            .expect("无法加载内置 IBM Plex Sans 字体");
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| HomePage {
                paths: [None, Some(4)],
                active: 0,
                split: true,
            })
        })
        .detach_and_log_err(cx);
    });
}
