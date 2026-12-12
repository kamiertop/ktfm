use std::{io, path::Path};

/// 使用普通用户可用的块数。虚拟文件系统可能不报告容量。
pub fn check_space(directory: &Path, required: u64) -> io::Result<()> {
    let Ok(stats) = rustix::fs::statvfs(directory) else {
        return Ok(());
    };
    if stats.f_blocks == 0 || stats.f_frsize == 0 {
        return Ok(());
    }
    compare(required, stats.f_bavail.saturating_mul(stats.f_frsize))
}

fn format_bytes(bytes: u64) -> String {
    for (unit, label) in [
        (1 << 40, "TiB"),
        (1 << 30, "GiB"),
        (1 << 20, "MiB"),
        (1024, "KiB"),
    ] {
        if bytes >= unit {
            return format!(
                "{}.{:02} {label}",
                bytes / unit,
                (bytes % unit) * 100 / unit
            );
        }
    }
    format!("{bytes} 字节")
}

fn compare(required: u64, available: u64) -> io::Result<()> {
    if required > available {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "目标磁盘空间不足，预计需要 {}，可用 {}",
                format_bytes(required),
                format_bytes(available)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_fit_and_overflow() {
        assert!(compare(12, 12).is_ok());
        assert_eq!(
            compare(13, 12).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
    }
}
