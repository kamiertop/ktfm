//! 用 ripgrep 的匹配器和流式搜索器查找文件内容。
use super::{NameMatcher, search_directory};
use grep_matcher::Matcher as _;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use std::collections::HashMap;
use std::path::PathBuf;

use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::Bytes};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use vfs::Directory;

use super::search::{Hit, walk_matches};

#[derive(Default)]
pub struct ContentFilter {
    pub extensions: Vec<String>,
    pub excluded: Vec<String>,
    pub git_ignore: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ContentLine {
    pub number: u64,
    pub text: String,
    pub highlight: std::ops::Range<usize>,
}

pub type Previews = HashMap<PathBuf, Vec<ContentLine>>;

fn snippet(matcher: &RegexMatcher, number: u64, line: &[u8]) -> ContentLine {
    let hit = matcher.find(line).ok().flatten();
    let start = hit.map_or(0, |m| m.start());
    let mut end = hit.map_or(start, |m| m.end()).min(start + 160);
    let mut left_edge = start.saturating_sub(48);
    let mut right_edge = line.len().min(end + 100);
    if let Ok(valid) = str::from_utf8(line) {
        left_edge = valid.ceil_char_boundary(left_edge);
        end = valid.floor_char_boundary(end);
        right_edge = valid.floor_char_boundary(right_edge);
    }
    let mut text = String::from_utf8_lossy(&line[left_edge..start]).into_owned();
    let left = text.len();
    text.push_str(&String::from_utf8_lossy(&line[start..end]));
    let right = text.len();
    text.push_str(&String::from_utf8_lossy(&line[end..right_edge]));
    ContentLine {
        number,
        text: text.replace(['\n', '\r', '\t'], " "),
        highlight: left..right,
    }
}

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
        let mut publish = publish;
        self.search_filtered(
            root,
            hidden,
            cancelled,
            &ContentFilter::default(),
            |batch, _| publish(batch),
        )
    }

    pub fn search_filtered(
        &self,
        root: &Path,
        hidden: bool,
        cancelled: &AtomicBool,
        filter: &ContentFilter,
        mut publish: impl FnMut(Directory, Previews) -> bool,
    ) -> io::Result<()> {
        match self {
            Self::FileName(m) => search_directory(root, m, hidden, cancelled, |batch| {
                publish(batch, HashMap::new())
            }),
            Self::Content(m) => search_contents(root, m, hidden, cancelled, filter, publish),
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
    filter: &ContentFilter,
    publish: impl FnMut(Directory, Previews) -> bool,
) -> io::Result<()> {
    walk_matches(
        root,
        hidden,
        cancelled,
        filter,
        || {
            let matcher = matcher.clone();
            let mut searcher = SearcherBuilder::new()
                .line_number(true)
                .binary_detection(BinaryDetection::quit(0))
                .heap_limit(Some(16 * 1024 * 1024))
                .build();
            move |entry| {
                if !entry.file_type().is_some_and(|ty| ty.is_file()) {
                    return Ok(None);
                }
                if !filter.extensions.is_empty()
                    && !entry
                        .path()
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| {
                            filter
                                .extensions
                                .iter()
                                .any(|value| ext.eq_ignore_ascii_case(value))
                        })
                {
                    return Ok(None);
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
                    return Ok(None);
                }
                let mut lines = Vec::new();
                let result = searcher.search_reader(
                    &matcher,
                    SearchInput { file, cancelled },
                    Bytes(|number, bytes| {
                        lines.push(snippet(&matcher, number, bytes));
                        Ok(lines.len() < 3 && !cancelled.load(Relaxed))
                    }),
                );
                if lines.is_empty() {
                    result?;
                    return Ok(None);
                }
                // 后续预览读取失败时仍保留已命中的文件，同时上报读取错误。
                Ok(Some(Hit {
                    lines,
                    incomplete: result.is_err(),
                }))
            }
        },
        publish,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_search_reports_numbered_utf8_previews() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir(root.join("target"))?;
        for path in ["target/skip.rs", "ignored.rs", "ok.RS", "other.txt"] {
            std::fs::write(
                root.join(path),
                "before\n示例 Apple 🍏\napple\napple\napple\n",
            )?;
        }
        std::fs::write(root.join(".gitignore"), "ignored.rs\n")?;
        let filter = ContentFilter {
            extensions: vec!["rs".into()],
            excluded: vec!["target".into()],
            git_ignore: true,
        };
        let mut hits = Previews::new();
        SearchMatcher::new(SearchMode::Content, "app.e", false, true)
            .unwrap()
            .search_filtered(root, false, &AtomicBool::new(false), &filter, |_, batch| {
                hits.extend(batch);
                true
            })?;
        assert_eq!(hits.len(), 1);
        let lines = &hits[&root.join("ok.RS")];
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].number, 2);
        assert_eq!(&lines[0].text[lines[0].highlight.clone()], "Apple");
        assert_eq!(lines[2].number, 4);
        Ok(())
    }
    #[test]
    fn cancellation_does_not_start_a_search() {
        let result = SearchMatcher::new(SearchMode::Content, "x", false, false)
            .unwrap()
            .search(Path::new("."), false, &AtomicBool::new(true), |_| true);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn partial_search_preserves_matches_and_unicode_boundaries() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("partial");
        let input = format!(
            "{}ahit{}{}\n{}",
            "汉".repeat(30),
            "字".repeat(60),
            "🍏".repeat(40),
            "z".repeat(17 * 1024 * 1024)
        );
        std::fs::write(&path, input)?;
        let mut previews = Previews::new();
        let mut errors = 0;
        SearchMatcher::new(SearchMode::Content, "hit字+", false, true)
            .unwrap()
            .search_filtered(
                dir.path(),
                false,
                &AtomicBool::new(false),
                &ContentFilter::default(),
                |batch, hits| {
                    errors += batch.read_errors;
                    previews.extend(hits);
                    true
                },
            )?;
        assert_eq!(errors, 1);
        let line = &previews[&path][0];
        assert!(!line.text.contains('�'));
        assert_eq!(
            &line.text[line.highlight.clone()],
            format!("hit{}", "字".repeat(52))
        );
        Ok(())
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
