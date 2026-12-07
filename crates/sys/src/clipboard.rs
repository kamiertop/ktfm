//! 将本地文件列表发布到 Linux 系统剪贴板。

use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext};
use url::Url;

// 复用同一个连接处理 X11 剪贴板请求，Wayland 不可用时由库回退到 X11。
static CLIPBOARD: Mutex<Option<ClipboardContext>> = Mutex::new(None);

/// 写入通用 URI 列表和桌面文件管理器识别的复制格式。
pub fn copy_files(paths: &[PathBuf]) -> clipboard_rs::Result<()> {
    let contents = file_contents(paths)?;
    let mut clipboard = CLIPBOARD
        .lock()
        .map_err(|_| io::Error::other("无法锁定系统剪贴板"))?;
    let clipboard = match &mut *clipboard {
        Some(clipboard) => clipboard,
        None => clipboard.insert(ClipboardContext::new()?),
    };
    clipboard.set(contents)
}

fn file_contents(paths: &[PathBuf]) -> io::Result<Vec<ClipboardContent>> {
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
    Ok(vec![
        ClipboardContent::Other("text/uri-list".into(), uri_list),
        ClipboardContent::Other("x-special/gnome-copied-files".into(), copied_files.clone()),
        ClipboardContent::Other("x-special/nautilus-clipboard".into(), copied_files),
        ClipboardContent::Other("application/x-kde-cutselection".into(), b"0".to_vec()),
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
        for (content, (expected_format, expected_data)) in contents.iter().zip([
            ("text/uri-list", uri_list.as_bytes()),
            ("x-special/gnome-copied-files", gnome.as_bytes()),
            ("x-special/nautilus-clipboard", gnome.as_bytes()),
            ("application/x-kde-cutselection", b"0".as_slice()),
        ]) {
            let ClipboardContent::Other(format, data) = content else {
                panic!("系统文件剪贴板需要带 MIME 类型的数据");
            };
            assert_eq!(format, expected_format);
            assert_eq!(data, expected_data);
        }
        assert_eq!(contents.len(), 4);
        Ok(())
    }
}
