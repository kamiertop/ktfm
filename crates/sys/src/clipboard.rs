//! 在 Linux 系统剪贴板上发布和读取本地文件列表。

use std::collections::HashSet;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::{env, io};

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext};
use url::Url;
use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Seat};

// 复用同一个连接处理 X11 剪贴板请求。
static X11_CLIPBOARD: Mutex<Option<ClipboardContext>> = Mutex::new(None);
// 读取使用独立连接：clipboard-rs 的上下文不会在释放时结束后台线程，必须复用。
static X11_READER: Mutex<Option<ClipboardContext>> = Mutex::new(None);

const URI_LIST: &str = "text/uri-list";
const GNOME_COPIED_FILES: &str = "x-special/gnome-copied-files";
const NAUTILUS_CLIPBOARD: &str = "x-special/nautilus-clipboard";
const KDE_CUT_SELECTION: &str = "application/x-kde-cutselection";

/// 从系统剪贴板读到的文件列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    /// 来源应用是否以剪切方式提供这些文件。
    pub cut: bool,
}

/// 写入通用 URI 列表和桌面文件管理器识别的复制格式。
pub fn copy_files(paths: &[PathBuf], cut: bool) -> clipboard_rs::Result<()> {
    let contents = file_contents(paths, cut)?;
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

/// 读取其他应用（文件管理器、聊天软件等）放到剪贴板上的本地文件。
///
/// 剪贴板中没有文件时返回 `Ok(None)`；已不存在的路径会被过滤掉。
pub fn read_files() -> clipboard_rs::Result<Option<ClipboardFiles>> {
    let files = if env::var_os("WAYLAND_DISPLAY").is_none() {
        read_files_x11()?
    } else {
        match read_files_wayland() {
            Ok(files) => files,
            // 与写入一致：合成器未开放数据控制时回退到 XWayland。
            Err(wayland_error) if env::var_os("DISPLAY").is_some() => read_files_x11()
                .map_err(|x11_error| format!("Wayland：{wayland_error}；X11：{x11_error}"))?,
            Err(wayland_error) => return Err(wayland_error),
        }
    };
    Ok(files.and_then(|mut files| {
        files.paths.retain(|path| path.symlink_metadata().is_ok());
        (!files.paths.is_empty()).then_some(files)
    }))
}

fn read_files_wayland() -> clipboard_rs::Result<Option<ClipboardFiles>> {
    let formats = match paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(formats) => formats,
        Err(paste::Error::NoSeats | paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    parse_files(&formats, |mime| {
        let (mut pipe, _) = paste::get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            paste::MimeType::Specific(mime),
        )?;
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn read_files_x11() -> clipboard_rs::Result<Option<ClipboardFiles>> {
    let mut clipboard = X11_READER
        .lock()
        .map_err(|_| io::Error::other("无法锁定 X11 剪贴板"))?;
    let clipboard = match &mut *clipboard {
        Some(clipboard) => clipboard,
        None => clipboard.insert(ClipboardContext::new()?),
    };
    // 没有所有者或所有者无响应时视为剪贴板中没有文件。
    let Ok(formats) = clipboard.available_formats() else {
        return Ok(None);
    };
    let formats = formats.into_iter().collect();
    parse_files(&formats, |mime| clipboard.get_buffer(mime))
}

/// 优先使用带复制/剪切语义的 GNOME 格式，其次是通用 URI 列表。
fn parse_files(
    formats: &HashSet<String>,
    mut read: impl FnMut(&str) -> clipboard_rs::Result<Vec<u8>>,
) -> clipboard_rs::Result<Option<ClipboardFiles>> {
    for mime in [GNOME_COPIED_FILES, NAUTILUS_CLIPBOARD] {
        if formats.contains(mime)
            && let Some(files) = parse_gnome_copied_files(&read(mime)?)
        {
            return Ok(Some(files));
        }
    }
    if !formats.contains(URI_LIST) {
        return Ok(None);
    }
    let paths = parse_uri_list(&read(URI_LIST)?);
    if paths.is_empty() {
        return Ok(None);
    }
    let cut = formats.contains(KDE_CUT_SELECTION)
        && read(KDE_CUT_SELECTION)?.first().copied() == Some(b'1');
    Ok(Some(ClipboardFiles { paths, cut }))
}

/// 解析 `copy|cut` 首行加 URI 列表的格式；新版 Nautilus 会多带一行格式名。
fn parse_gnome_copied_files(bytes: &[u8]) -> Option<ClipboardFiles> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != NAUTILUS_CLIPBOARD);
    let cut = match lines.next()? {
        "copy" => false,
        "cut" => true,
        _ => return None,
    };
    let paths: Vec<_> = lines.filter_map(file_uri_to_path).collect();
    (!paths.is_empty()).then_some(ClipboardFiles { paths, cut })
}

fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(file_uri_to_path)
        .collect()
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    (url.scheme() == "file").then(|| url.to_file_path().ok())?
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

fn file_contents(paths: &[PathBuf], cut: bool) -> io::Result<[(&'static str, Vec<u8>); 4]> {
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
    let action = if cut { "cut" } else { "copy" };
    let copied_files = format!("{action}\n{}", uris.join("\n")).into_bytes();
    Ok([
        (URI_LIST, uri_list),
        (GNOME_COPIED_FILES, copied_files.clone()),
        (NAUTILUS_CLIPBOARD, copied_files),
        (KDE_CUT_SELECTION, if cut { b"1" } else { b"0" }.to_vec()),
    ])
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    use super::*;

    #[test]
    fn file_clipboard_encodes_multiple_paths_in_desktop_formats() -> io::Result<()> {
        let path = Path::new(OsStr::from_bytes(b"/tmp/\xff\nfile"));
        let contents = file_contents(
            &[PathBuf::from("/tmp/一 #%.txt"), path.to_path_buf()],
            false,
        )?;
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

    fn parse(contents: &[(&str, &[u8])]) -> Option<ClipboardFiles> {
        let data: HashMap<_, _> = contents.iter().copied().collect();
        let formats = data.keys().map(|mime| (*mime).to_owned()).collect();
        parse_files(&formats, |mime| Ok(data[mime].to_vec())).expect("读取模拟剪贴板")
    }

    #[test]
    fn reads_files_written_by_ktfm() -> io::Result<()> {
        let paths = [PathBuf::from("/tmp/一 #%.txt"), PathBuf::from("/tmp/b")];
        for cut in [false, true] {
            let contents = file_contents(&paths, cut)?;
            let contents: Vec<_> = contents
                .iter()
                .map(|(mime, data)| (*mime, data.as_slice()))
                .collect();
            assert_eq!(
                parse(&contents),
                Some(ClipboardFiles {
                    paths: paths.to_vec(),
                    cut
                })
            );
        }
        Ok(())
    }

    #[test]
    fn reads_plain_uri_list_from_other_apps() {
        // 聊天软件等通常只提供 text/uri-list，并可能带注释和非文件 URI。
        let files = parse(&[(
            "text/uri-list",
            b"# comment\r\nfile:///home/u/a.png\r\nhttps://example.com/x\r\nfile://localhost/tmp/b%20c\r\n",
        )]);
        assert_eq!(
            files,
            Some(ClipboardFiles {
                paths: vec![PathBuf::from("/home/u/a.png"), PathBuf::from("/tmp/b c")],
                cut: false,
            })
        );
        let cut = parse(&[
            ("text/uri-list", b"file:///tmp/a\n"),
            ("application/x-kde-cutselection", b"1"),
        ]);
        assert!(cut.is_some_and(|files| files.cut));
    }

    #[test]
    fn reads_nautilus_clipboard_with_header_and_ignores_text() {
        let files = parse(&[(
            "x-special/nautilus-clipboard",
            b"x-special/nautilus-clipboard\ncut\nfile:///tmp/a\n",
        )]);
        assert_eq!(
            files,
            Some(ClipboardFiles {
                paths: vec![PathBuf::from("/tmp/a")],
                cut: true,
            })
        );
        assert_eq!(parse(&[("text/plain", b"file:///tmp/a")]), None);
        assert_eq!(parse(&[("text/uri-list", b"https://example.com\n")]), None);
    }
}
