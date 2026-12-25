use std::ffi::OsStr;
use std::path::Path;

/// 文件名可识别的压缩或归档格式。
#[derive(Clone, Copy)]
pub enum CompressKind {
    SevenZip,
    Zip,
    Tar,
    Xz2,
    Zstd,
    Flate2,
    Bzip2,
    Rar,
    UnSupported,
}

impl CompressKind {
    /// 通过后缀决定是否尝试解压，实际内容由解码器校验。
    #[must_use]
    pub fn for_path(path: &Path) -> Self {
        suffix(path).map_or(Self::UnSupported, |(kind, _)| kind)
    }

    #[must_use]
    pub fn is_supported(self) -> bool {
        cfg!(target_os = "linux") && !matches!(self, Self::UnSupported)
    }
}

pub(crate) fn suffix(path: &Path) -> Option<(CompressKind, &OsStr)> {
    use CompressKind::{Bzip2, Flate2, Rar, SevenZip, Tar, Xz2, Zip, Zstd};

    let name = path.file_name()?.as_encoded_bytes();
    [
        (
            Tar,
            &[
                ".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tgz", ".txz", ".tzst", ".tbz2",
                ".tbz", ".tar",
            ][..],
        ),
        (Zip, &[".zip"][..]),
        (SevenZip, &[".7z"][..]),
        (Rar, &[".rar"][..]),
        (Flate2, &[".gz"][..]),
        (Xz2, &[".xz"][..]),
        (Zstd, &[".zst"][..]),
        (Bzip2, &[".bz2"][..]),
    ]
    .into_iter()
    .find_map(|(kind, extensions)| {
        extensions.iter().find_map(|extension| {
            let split = name.len().checked_sub(extension.len())?;
            let (stem, tail) = name.split_at(split);
            if matches!(stem, b"" | b"." | b"..")
                || !tail.eq_ignore_ascii_case(extension.as_bytes())
            {
                return None;
            }
            // SAFETY: 从原始 OsStr 的 ASCII 后缀边界处切分。
            #[allow(unsafe_code)]
            let stem = unsafe { OsStr::from_encoded_bytes_unchecked(stem) };
            Some((kind, stem))
        })
    })
}

/// 判断路径是否具有受支持的归档扩展名。
#[must_use]
pub fn is_archive_path(path: &Path) -> bool {
    suffix(path).is_some()
}

/// 可由文件管理器创建的压缩包格式。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum CompressionFormat {
    #[default]
    Zip,
    EncryptedZip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SevenZip,
    EncryptedSevenZip,
}

impl CompressionFormat {
    /// 文件扩展名，不含前导点。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip | Self::EncryptedZip => "zip",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarBz2 => "tar.bz2",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
            Self::SevenZip | Self::EncryptedSevenZip => "7z",
        }
    }

    #[must_use]
    pub const fn requires_password(self) -> bool {
        matches!(self, Self::EncryptedZip | Self::EncryptedSevenZip)
    }
}
