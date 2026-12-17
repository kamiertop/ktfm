//! 程序路径在切换工作目录之前解析，参数直接传给进程，不经过 Shell。
use async_process::Command;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::opener::resolve_executable;

pub fn resolve(program: &str) -> io::Result<PathBuf> {
    let path = Path::new(program);
    if !path.is_absolute() && path.file_name() != Some(path.as_os_str()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入程序名或绝对路径",
        ));
    }
    resolve_executable(program)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("找不到可执行程序：{program}"),
            )
        })
}

/// 只交给支持行号定位的图形编辑器，避免直接启动带执行权限的搜索结果。
pub async fn open_at_line(path: &Path, line: u64) -> io::Result<()> {
    for (program, flag) in [
        ("code", "--goto"),
        ("codium", "--goto"),
        ("code-insiders", "--goto"),
        ("kate", "--line"),
        ("zed", ""),
    ] {
        let Ok(binary) = resolve(program) else {
            continue;
        };
        let mut command = Command::new(binary);
        if !flag.is_empty() {
            command.arg(flag);
        }
        if program == "kate" {
            command.arg(line.to_string()).arg(path);
        } else {
            let mut arg = path.as_os_str().to_owned();
            arg.push(format!(":{line}"));
            command.arg(arg);
        }
        let status = command.stdin(Stdio::null()).status().await?;
        return if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("{program} 打开失败：{status}")))
        };
    }
    Err(io::Error::other(
        "未找到支持跳转行号的编辑器，请安装 VS Code、VSCodium、Kate 或 Zed",
    ))
}

pub async fn run(program: &str, args: &[String], path: &Path) -> io::Result<()> {
    let mut command = Command::new(resolve(program)?);
    if let Some(parent) = path.parent() {
        command.current_dir(parent);
    }
    let status = command
        .args(args.iter().map(|arg| expand(arg, path)))
        .stdin(Stdio::null())
        .status()
        .await?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(status.to_string()))
    }
}

fn expand(mut template: &str, path: &Path) -> OsString {
    let mut arg = OsString::new();
    while let Some((prefix, rest)) = template.split_once('{') {
        arg.push(prefix);
        let Some((key, tail)) = rest.split_once('}') else {
            arg.push("{");
            arg.push(rest);
            return arg;
        };
        match key {
            "path" => arg.push(path),
            "name" => arg.push(path.file_name().unwrap_or_default()),
            "stem" => arg.push(path.file_stem().unwrap_or_default()),
            "parent" => arg.push(path.parent().unwrap_or(Path::new("/"))),
            _ => arg.push(format!("{{{key}}}")),
        }
        template = tail;
    }
    arg.push(template);
    arg
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_relative_program_paths() {
        for token in ["./program", "sub/program", "../program", ""] {
            assert!(resolve(token).is_err());
        }
        #[cfg(unix)]
        assert!(resolve("/bin/sh").unwrap().is_absolute());
    }
    #[test]
    fn arguments_are_expanded_once() {
        let path = Path::new("/tmp/a b;{name}.JPG");
        assert_eq!(expand("{parent}/{stem}.png", path), "/tmp/a b;{name}.png");
        assert_eq!(expand("{path}", path), path.as_os_str());
    }
}
