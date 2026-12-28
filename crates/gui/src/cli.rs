use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

pub const HELP_TEXT: &str = "\
ktfm - A Linux file manager with split panes, content search and a built-in terminal

Usage: ktfm [OPTIONS] [PATH...]

Arguments:
  [PATH...]  Open directories in tabs or select files in their parent directories

Options:
  -h, --help     Print help
  -V, --version  Print version
";

#[derive(Debug, PartialEq, Eq)]
pub enum CliAction {
    Help,
    Version,
    Open(Vec<PathBuf>),
}

/// 解析命令行参数。遇到 `--` 后所有参数均按目录路径处理。
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> CliAction {
    let mut paths = Vec::new();
    let mut literal = false;
    for arg in args {
        if !literal {
            if arg == "--" {
                literal = true;
                continue;
            }
            if arg == "-h" || arg == "--help" {
                return CliAction::Help;
            }
            if arg == "-V" || arg == "--version" {
                return CliAction::Version;
            }
        }
        paths.push(PathBuf::from(arg));
    }
    CliAction::Open(paths)
}

/// 提取 `--` 规则过滤后的位置参数路径列表。
pub fn positional_paths(args: impl IntoIterator<Item = OsString>) -> Vec<PathBuf> {
    match parse_args(args) {
        CliAction::Open(paths) => paths,
        CliAction::Help | CliAction::Version => Vec::new(),
    }
}

/// 向标准输出写入帮助或版本信息，忽略管道关闭错误。
pub fn write_stdout(text: &str) {
    let _ = io::stdout().write_all(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn recognizes_help_and_version_flags() {
        assert_eq!(parse_args(os(&["-h"])), CliAction::Help);
        assert_eq!(parse_args(os(&["--help"])), CliAction::Help);
        assert_eq!(parse_args(os(&["-V"])), CliAction::Version);
        assert_eq!(parse_args(os(&["--version"])), CliAction::Version);
        assert_eq!(parse_args(os(&["/tmp", "--help"])), CliAction::Help);
    }

    #[test]
    fn treats_arguments_after_double_dash_as_paths() {
        let action = parse_args(os(&["/tmp", "--", "-h", "--version", "-dir"]));
        assert_eq!(
            action,
            CliAction::Open(vec![
                PathBuf::from("/tmp"),
                PathBuf::from("-h"),
                PathBuf::from("--version"),
                PathBuf::from("-dir"),
            ])
        );
        assert_eq!(
            positional_paths(os(&["--", "-V"])),
            vec![PathBuf::from("-V")]
        );
    }
}
