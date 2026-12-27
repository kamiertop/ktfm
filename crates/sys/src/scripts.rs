//! 程序路径在切换工作目录之前解析，参数直接传给进程，不经过 Shell。
use async_process::Command;
use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::opener::resolve_executable_in;

pub fn resolve(program: &str) -> io::Result<PathBuf> {
    futures_lite::future::block_on(resolve_script(program)).map(|(path, _)| path)
}

fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
    // 切换工作目录之前只接受绝对路径，跳过 PATH 中的空项和相对目录。
    resolve_executable_in(
        program,
        env::split_paths(path).filter(|dir| dir.is_absolute()),
    )
}

async fn resolve_script(program: &str) -> io::Result<(PathBuf, Option<OsString>)> {
    let path = Path::new(program);
    if !path.is_absolute() && path.file_name() != Some(path.as_os_str()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入程序名或绝对路径",
        ));
    }
    if let Some(binary) = find_program(program, &env::var_os("PATH").unwrap_or_default()) {
        return Ok((binary, None));
    }
    // 桌面会话可能没有加载终端的 PATH。只为缺失的程序名启动 Shell。
    #[cfg(target_os = "linux")]
    if !path.is_absolute()
        && let Some(search_path) = shell_path().await
        && let Some(binary) = find_program(program, &search_path)
    {
        return Ok((binary, Some(search_path)));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("找不到可执行程序：{program}"),
    ))
}

#[cfg(target_os = "linux")]
async fn shell_path() -> Option<OsString> {
    use async_io::Timer;
    use futures_lite::future;
    use std::time::Duration;

    let shell = PathBuf::from(env::var_os("SHELL")?);
    if !shell.is_absolute() {
        return None;
    }
    // Bash 的交互式非登录会话读取 .bashrc，Zsh 登录时还会读取 .zprofile。
    let flags = if shell.ends_with("zsh") {
        "-ilc"
    } else {
        "-ic"
    };
    let read_path = async {
        // 固定命令不拼接脚本或文件名。用标记和空字节界定 PATH，忽略启动脚本的输出。
        let mut child = Command::new(shell)
            .args([
                flags,
                r"/usr/bin/printf '\0KTFM_PATH='; exec /usr/bin/printenv -0 PATH",
            ])
            .current_dir(env::home_dir()?)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let path = read_shell_path(child.stdout.take()?).await?;
        child.status().await.ok()?.success().then_some(path)
    };
    // 用户的启动脚本可能等待输入，不能一直占用配置保存队列。
    future::or(read_path, async {
        Timer::after(Duration::from_secs(2)).await;
        None
    })
    .await
}

// 启动脚本的后台进程可能继承输出管道，读完 PATH 后无需等待整个管道关闭。
#[cfg(target_os = "linux")]
async fn read_shell_path(output: impl futures_lite::io::AsyncRead + Unpin) -> Option<OsString> {
    use futures_lite::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
    use std::os::unix::ffi::OsStrExt as _;

    let mut reader = BufReader::new(output.take(256 * 1024));
    let mut field = Vec::new();
    while reader.read_until(0, &mut field).await.ok()? > 0 {
        let bytes = field.strip_suffix(&[0])?;
        if let Some(path) = bytes.strip_prefix(b"KTFM_PATH=") {
            let dirs = env::split_paths(OsStr::from_bytes(path));
            return env::join_paths(dirs.filter(|dir| dir.is_absolute())).ok();
        }
        field.clear();
    }
    None
}

/// 只交给支持行号定位的图形编辑器，避免直接启动带执行权限的搜索结果。
pub async fn open_at_line(path: &Path, line: u64) -> io::Result<()> {
    let search_path = env::var_os("PATH").unwrap_or_default();
    for (program, flag) in [
        ("code", "--goto"),
        ("codium", "--goto"),
        ("code-insiders", "--goto"),
        ("kate", "--line"),
        ("zed", ""),
    ] {
        let Some(binary) = find_program(program, &search_path) else {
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
    let (binary, search_path) = resolve_script(program).await?;
    let mut command = Command::new(binary);
    if let Some(search_path) = search_path {
        command.env("PATH", search_path);
    }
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
    #[cfg(target_os = "linux")]
    #[test]
    fn shell_path_stops_at_the_terminator_and_skips_relative_directories() {
        use futures_lite::{
            future::block_on,
            io::{AsyncReadExt as _, repeat},
        };

        let output = &b"welcome\0KTFM_PATH=.:/bin::tools:/my tools\0"[..];
        let path = block_on(read_shell_path(output.chain(repeat(b'x'))));
        assert_eq!(path, Some(OsString::from("/bin:/my tools")));
        assert!(block_on(read_shell_path(&b"KTFM_PATH=/partial"[..])).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_scripts_use_shell_path_for_program_and_helpers() -> io::Result<()> {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        use std::process::Command;

        const FIXTURE: &str = "KTFM_TEST_SCRIPT_HOME";
        if let Some(home) = env::var_os(FIXTURE) {
            let home = PathBuf::from(home);
            assert_eq!(resolve("custom-tool")?, home.join("my tools/custom-tool"));
            assert_eq!(resolve("sh")?, home.join("bin/sh"));
            assert_eq!(
                resolve("not-executable").unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            futures_lite::future::block_on(run(
                "custom-tool",
                &["{name}".into()],
                &home.join("file"),
            ))?;
            return Ok(());
        }

        // 在子进程中模拟桌面环境，避免修改并行测试的 PATH。
        let root = tempfile::tempdir()?;
        let bin = root.path().join("my tools");
        fs::create_dir(&bin)?;
        fs::create_dir(root.path().join("bin"))?;
        symlink("/bin/sh", root.path().join("bin/sh"))?;
        symlink("/bin/sh", bin.join("sh"))?;
        symlink("/bin/sh", bin.join("helper"))?;
        let tool = bin.join("custom-tool");
        fs::write(&tool, "#!/usr/bin/env helper\n[ \"$1\" = file ]\n")?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
        fs::write(bin.join("not-executable"), b"")?;
        fs::write(
            root.path().join(".bashrc"),
            r#"echo welcome
export PATH=".:$HOME/my tools:$PATH""#,
        )?;
        let status = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "scripts::tests::desktop_scripts_use_shell_path_for_program_and_helpers",
            ])
            .env_clear()
            .env(FIXTURE, root.path())
            .env("HOME", root.path())
            .env("SHELL", "/bin/bash")
            .env("PATH", root.path().join("bin"))
            .status()?;
        assert!(status.success());
        Ok(())
    }

    #[test]
    fn arguments_are_expanded_once() {
        let path = Path::new("/tmp/a b;{name}.JPG");
        assert_eq!(expand("{parent}/{stem}.png", path), "/tmp/a b;{name}.png");
        assert_eq!(expand("{path}", path), path.as_os_str());
    }
}
