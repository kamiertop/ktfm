//! 用 ripgrep 的匹配器和流式搜索器查找文件内容。
use super::{NameMatcher, search_directory};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};

use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::Bytes};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use vfs::Directory;

use super::search::walk_matches;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    #[default]
    FileName,
    Content,
}

#[derive(Clone)]
pub enum SearchMatcher {
    FileName(NameMatcher),
    Content(RegexMatcher),
}
impl SearchMatcher {
    pub fn new(
        mode: SearchMode,
        query: &str,
        case_sensitive: bool,
        regex: bool,
    ) -> Result<Self, String> {
        match mode {
            SearchMode::FileName => NameMatcher::new(query, case_sensitive, regex)
                .map(Self::FileName)
                .map_err(|e| e.to_string()),
            SearchMode::Content => RegexMatcherBuilder::new()
                .case_insensitive(!case_sensitive)
                .fixed_strings(!regex)
                .multi_line(true)
                .line_terminator(Some(b'\n'))
                .size_limit(1024 * 1024)
                .build(query)
                .map(Self::Content)
                .map_err(|e| e.to_string()),
        }
    }
    pub fn name(&self) -> NameMatcher {
        match self {
            Self::FileName(m) => m.clone(),
            Self::Content(_) => NameMatcher::All,
        }
    }
    pub fn search(
        &self,
        root: &Path,
        hidden: bool,
        cancelled: &AtomicBool,
        publish: impl FnMut(Directory) -> bool,
    ) -> io::Result<()> {
        match self {
            Self::FileName(m) => search_directory(root, m, hidden, cancelled, publish),
            Self::Content(m) => search_contents(root, m, hidden, cancelled, publish),
        }
    }
}

struct SearchInput<'a> {
    file: File,
    cancelled: &'a AtomicBool,
}

impl Read for SearchInput<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // 没有匹配的大文件也要及时响应取消。返回 EOF，避免 Interrupted 被重试。
        if self.cancelled.load(Relaxed) {
            return Ok(0);
        }
        self.file.read(buffer)
    }
}

fn search_contents(
    root: &Path,
    matcher: &RegexMatcher,
    hidden: bool,
    cancelled: &AtomicBool,
    publish: impl FnMut(Directory) -> bool,
) -> io::Result<()> {
    walk_matches(
        root,
        hidden,
        cancelled,
        || {
            let matcher = matcher.clone();
            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(0))
                .heap_limit(Some(16 * 1024 * 1024))
                .build();
            move |entry| {
                if !entry.file_type().is_some_and(|ty| ty.is_file()) {
                    return Ok(false);
                }
                let mut options = OpenOptions::new();
                options.read(true);
                #[cfg(target_os = "linux")]
                {
                    use rustix::fs::OFlags;
                    use std::os::unix::fs::OpenOptionsExt;
                    // 枚举后文件可能被换成链接或管道。
                    options
                        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed());
                }
                let file = options.open(entry.path())?;
                if !file.metadata()?.is_file() {
                    return Ok(false);
                }
                let mut found = false;
                searcher.search_reader(
                    &matcher,
                    SearchInput { file, cancelled },
                    Bytes(|_, _| {
                        found = true;
                        Ok(false)
                    }),
                )?;
                Ok(found)
            }
        },
        publish,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_does_not_start_a_search() {
        let result = SearchMatcher::new(SearchMode::Content, "x", false, false)
            .unwrap()
            .search(Path::new("."), false, &AtomicBool::new(true), |_| true);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn oversized_line_counts_as_read_error() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("long"), vec![b'a'; 17 * 1024 * 1024])?;
        let mut errors = 0;
        SearchMatcher::new(SearchMode::Content, "missing", false, false)
            .unwrap()
            .search(dir.path(), false, &AtomicBool::new(false), |batch| {
                errors += batch.read_errors;
                true
            })?;
        assert_eq!(errors, 1);
        Ok(())
    }
    #[test]
    fn matches_content_and_respects_flags() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["a\nb", ".hidden"] {
            std::fs::write(dir.path().join(name), "Hello.World")?;
        }
        std::fs::write(dir.path().join("binary"), b"\0Hello.World")?;
        std::fs::write(dir.path().join("other"), "HelloXWorld")?;
        let count = |query: &str, case, regex, hidden| -> io::Result<usize> {
            let mut n = 0;
            SearchMatcher::new(SearchMode::Content, query, case, regex)
                .unwrap()
                .search(dir.path(), hidden, &AtomicBool::new(false), |batch| {
                    n += batch.entries.len();
                    true
                })?;
            Ok(n)
        };
        assert_eq!(count("hello.", false, false, false)?, 1);
        assert_eq!(count("hello.", true, false, false)?, 0);
        assert_eq!(count("^Hello", true, true, true)?, 3);
        Ok(())
    }
}
