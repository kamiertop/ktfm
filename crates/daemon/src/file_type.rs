use std::path::Path;

use vfs::EntryKind;

#[derive(Clone, Copy)]
pub enum FileType {
    Folder,
    Video,
    Audio,
    ImagePreview,
    Image,
    Archive,
    Pdf,
    Word,
    PowerPoint,
    Excel,
    Csv,
    Tsv,
    Document,
    Presentation,
    Spreadsheet,
    Text,
    Book,
    Mail,
    Calendar,
    Contact,
    Code,
    File,
    Symlink,
    Other,
    Missing,
}

impl FileType {
    /// 稳定的类型排序键，不受界面语言影响。
    pub fn sort_key(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::ImagePreview | Self::Image => "image",
            Self::Archive => "archive",
            Self::Pdf => "pdf",
            Self::Word => "word",
            Self::PowerPoint => "powerpoint",
            Self::Excel => "excel",
            Self::Csv => "csv",
            Self::Tsv => "tsv",
            Self::Document => "document",
            Self::Presentation => "presentation",
            Self::Spreadsheet => "spreadsheet",
            Self::Text => "text",
            Self::Book => "book",
            Self::Mail => "mail",
            Self::Calendar => "calendar",
            Self::Contact => "contact",
            Self::Code => "code",
            Self::File => "file",
            Self::Symlink => "symlink",
            Self::Other => "other",
            Self::Missing => "missing",
        }
    }

    pub fn previewable(self) -> bool {
        matches!(
            self,
            Self::Video | Self::Audio | Self::ImagePreview | Self::Image
        )
    }
}

pub fn file_type(kind: EntryKind, path: &Path) -> FileType {
    match kind {
        EntryKind::Directory => FileType::Folder,
        EntryKind::File => {
            let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
            match extension.to_ascii_lowercase().as_str() {
                "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "flv" | "mpeg" | "mpg"
                | "mts" | "m2ts" | "3gp" => FileType::Video,
                "mp3" | "m4a" | "flac" | "ogg" | "oga" | "opus" | "wav" | "aac" | "aif"
                | "aiff" | "wma" => FileType::Audio,
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "avif"
                | "svg" => FileType::ImagePreview,
                "ico" | "heic" | "heif" | "jxl" => FileType::Image,
                "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "tgz" => {
                    FileType::Archive
                }
                "pdf" => FileType::Pdf,
                "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" => FileType::Word,
                "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "ppsm" | "pot" | "potx" | "potm" => {
                    FileType::PowerPoint
                }
                "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" => FileType::Excel,
                "csv" => FileType::Csv,
                "tsv" => FileType::Tsv,
                "odt" | "ott" | "wps" | "wpt" | "pages" | "rtf" => FileType::Document,
                "odp" | "otp" | "dps" | "dpt" | "key" => FileType::Presentation,
                "ods" | "ots" | "et" | "ett" | "numbers" => FileType::Spreadsheet,
                "txt" | "log" | "md" | "markdown" => FileType::Text,
                "epub" | "mobi" | "azw" | "azw3" => FileType::Book,
                "eml" | "msg" => FileType::Mail,
                "ics" => FileType::Calendar,
                "vcf" => FileType::Contact,
                "rs" | "py" | "js" | "ts" | "html" | "css" | "json" | "toml" | "yml" | "yaml"
                | "sh" => FileType::Code,
                _ => FileType::File,
            }
        }
        EntryKind::Symlink => FileType::Symlink,
        EntryKind::Other => FileType::Other,
        EntryKind::Missing => FileType::Missing,
    }
}
