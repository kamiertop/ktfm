rust_i18n::i18n!("locales", fallback = "en");
#[macro_use]
mod i18n;
mod app;
mod assets;
mod cli;
mod components;
mod model;
mod style;

use cli::CliAction;
use gpui_kit::assets::AllAssets;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;

fn main() {
    match cli::parse_args(std::env::args_os().skip(1)) {
        CliAction::Help => {
            cli::write_stdout(cli::HELP_TEXT);
            return;
        }
        CliAction::Version => {
            cli::write_stdout(&format!("ktfm {}\n", env!("CARGO_PKG_VERSION")));
            return;
        }
        CliAction::Open(_) => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .init();
    tracing::debug!("启动 ktfm");

    gpui_kit::application().with_assets(AllAssets).run(|cx| {
        gpui_kit::init(cx);
        style::install_themes(cx);

        // 最后一个窗口关闭后仍可能有文件任务或剪贴板请求。
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        #[cfg(target_os = "linux")]
        if std::env::args_os().skip(1).eq(["--file-chooser-service"]) {
            app::chooser::start(cx);
            return;
        }
        cx.on_window_closed(|cx, _| {
            app::FileJobs::quit_if_idle(cx);
        })
        .detach();

        app::App::open_main_window(cx);
    });
}
