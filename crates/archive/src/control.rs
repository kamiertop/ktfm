//! 文件任务在读写检查点响应取消，最终发布与取消互斥。

use std::fmt;
#[cfg(target_os = "linux")]
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

const RUNNING: u8 = 0;
const CANCELLED: u8 = 1;
const PUBLISHING: u8 = 2;

/// 可由界面和后台线程共享的任务控制。
#[derive(Default)]
pub struct JobControl {
    state: AtomicU8,
    estimating: AtomicBool,
    copied: AtomicU64,
    completed: AtomicU64,
    total: AtomicU64,
}

impl JobControl {
    /// 复制子进程累计处理的逻辑字节，独立于按项目计算的进度。
    pub fn add_copied(&self, bytes: u64) {
        self.copied.fetch_add(bytes, Relaxed);
    }
    #[must_use]
    pub fn copied_bytes(&self) -> u64 {
        self.copied.load(Relaxed)
    }

    pub fn is_estimating(&self) -> bool {
        self.estimating.load(Relaxed)
    }
    pub fn estimating<T>(&self, scan: impl FnOnce() -> T) -> T {
        self.estimating.store(true, Relaxed);
        let result = scan();
        self.estimating.store(false, Relaxed);
        result
    }

    /// 请求取消。已经开始发布结果的任务继续完成。
    pub fn cancel(&self) {
        let _ = self
            .state
            .compare_exchange(RUNNING, CANCELLED, Relaxed, Relaxed);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.state.load(Relaxed) == CANCELLED
    }

    /// 任务已完成的工作量和总量。总量未知时返回空值。
    #[must_use]
    pub fn progress(&self) -> Option<(u64, u64)> {
        let total = self.total.load(Relaxed);
        (total != 0).then(|| (self.completed.load(Relaxed).min(total), total))
    }

    /// 设置任务的总工作量，0 表示总量未知。
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Relaxed);
    }

    /// 更新任务已完成的工作量，进度只会前进。
    pub fn set_completed(&self, completed: u64) {
        self.completed.fetch_max(completed, Relaxed);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            // Interrupted 会被部分 I/O 辅助函数自动重试。
            Err(io::Error::other("任务已取消"))
        } else {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn begin_publish(&self) -> io::Result<()> {
        let _ = self
            .state
            .compare_exchange(RUNNING, PUBLISHING, Relaxed, Relaxed);
        self.check()
    }
}

#[cfg(target_os = "linux")]
pub(super) struct CheckedRead<'a, R> {
    reader: R,
    control: &'a JobControl,
    count_bytes: bool,
}

#[cfg(target_os = "linux")]
impl<'a, R> CheckedRead<'a, R> {
    pub(super) fn new(reader: R, control: &'a JobControl) -> Self {
        Self {
            reader,
            control,
            count_bytes: false,
        }
    }

    pub(super) fn counting(mut self) -> Self {
        self.count_bytes = true;
        self
    }
}

#[cfg(target_os = "linux")]
impl<R: Read> Read for CheckedRead<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.control.check()?;
        let count = self.reader.read(bytes)?;
        if self.count_bytes {
            self.control.completed.fetch_add(count as u64, Relaxed);
        }
        Ok(count)
    }
}

#[cfg(target_os = "linux")]
impl<R: Seek> Seek for CheckedRead<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.control.check()?;
        self.reader.seek(position)
    }
}

/// 归档需要密码，或已提供的密码无法解开内容。
#[derive(Debug)]
pub struct ArchivePasswordError {
    pub retry: bool,
}

impl fmt::Display for ArchivePasswordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.retry {
            "密码错误或压缩包已损坏"
        } else {
            "此压缩包需要密码"
        })
    }
}

impl std::error::Error for ArchivePasswordError {}
