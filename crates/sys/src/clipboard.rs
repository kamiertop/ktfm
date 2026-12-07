//! 将本地文件列表发布到 Linux 系统剪贴板。

use std::path::PathBuf;
use std::sync::Mutex;
use std::{env, io};

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext};
use url::Url;
use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};

// 复用同一个连接处理 X11 剪贴板请求。
static X11_CLIPBOARD: Mutex<Option<ClipboardContext>> = Mutex::new(None);

/// 写入通用 URI 列表和桌面文件管理器识别的复制格式。
pub fn copy_files(paths: &[PathBuf]) -> clipboard_rs::Result<()> {
    let contents = file_contents(paths)?;
    if env::var_os("WAYLAND_DISPLAY").is_none() {
        return copy_files_x11(contents);
    }

    let sources = contents
        .iter()
        .map(|(mime, bytes)| MimeSource {
            source: Source::Bytes(bytes.clone().into_boxed_slice()),
            mime_type: MimeType::Specific((*mime).into()),
        })
        .collect();
    let mut options = Options::new();
    options.omit_additional_text_mime_types(true);
    match options.copy_multi(sources) {
        Ok(()) => Ok(()),
        // 合成器未开放数据控制时，可以通过 XWayland 发布同一组格式。
        Err(wayland_error) if env::var_os("DISPLAY").is_some() => copy_files_x11(contents)
            .map_err(|x11_error| format!("Wayland：{wayland_error}；X11：{x11_error}").into()),
        Err(wayland_error) => Err(wayland_error.into()),
    }
}

fn copy_files_x11(contents: [(&str, Vec<u8>); 4]) -> clipboard_rs::Result<()> {
    let mut clipboard = X11_CLIPBOARD
        .lock()
        .map_err(|_| io::Error::other("无法锁定 X11 剪贴板"))?;
    let clipboard = match &mut *clipboard {
        Some(clipboard) => clipboard,
        None => clipboard.insert(ClipboardContext::new()?),
    };
    clipboard.set(
        contents
            .into_iter()
            .map(|(mime, bytes)| ClipboardContent::Other(mime.into(), bytes))
            .collect(),
    )
}

fn file_contents(paths: &[PathBuf]) -> io::Result<[(&'static str, Vec<u8>); 4]> {
    if paths.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "文件列表为空"));
    }
    let uris = paths
        .iter()
        .map(|path| {
            Url::from_file_path(path).map(String::from).map_err(|()| {
                io::Error::new(io::ErrorKind::InvalidInput, "剪贴板文件路径必须为绝对路径")
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let uri_list = format!("{}\r\n", uris.join("\r\n")).into_bytes();
    let copied_files = format!("copy\n{}", uris.join("\n")).into_bytes();
    Ok([
        ("text/uri-list", uri_list),
        ("x-special/gnome-copied-files", copied_files.clone()),
        ("x-special/nautilus-clipboard", copied_files),
        ("application/x-kde-cutselection", b"0".to_vec()),
    ])
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    use super::*;

    #[test]
    fn file_clipboard_encodes_multiple_paths_in_desktop_formats() -> io::Result<()> {
        let path = Path::new(OsStr::from_bytes(b"/tmp/\xff\nfile"));
        let contents = file_contents(&[PathBuf::from("/tmp/一 #%.txt"), path.to_path_buf()])?;
        let encoded_paths = [
            "file:///tmp/%E4%B8%80%20%23%25.txt",
            "file:///tmp/%FF%0Afile",
        ];
        let gnome = format!("copy\n{}", encoded_paths.join("\n"));
        let uri_list = format!("{}\r\n", encoded_paths.join("\r\n"));
        for ((format, data), (expected_format, expected_data)) in contents.into_iter().zip([
            ("text/uri-list", uri_list.as_bytes()),
            ("x-special/gnome-copied-files", gnome.as_bytes()),
            ("x-special/nautilus-clipboard", gnome.as_bytes()),
            ("application/x-kde-cutselection", b"0".as_slice()),
        ]) {
            assert_eq!(format, expected_format);
            assert_eq!(data, expected_data);
        }
        Ok(())
    }
}
