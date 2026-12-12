use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use hex_color::HexColor;
use uuid::Uuid;

use crate::config::workspace::SavedPath;

/// 聚合来自不同目录的文件和文件夹。
#[derive(Debug, Clone)]
pub struct TagItem {
    pub id: Uuid,
    pub name: String,
    pub color: Option<HexColor>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub paths: BTreeSet<SavedPath>,
}

impl TagItem {
    pub fn new(name: String, color: Option<HexColor>, note: Option<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            name,
            color,
            note,
            created_at: now,
            updated_at: now,
            paths: BTreeSet::new(),
        }
    }

    pub fn update(
        &mut self,
        name: String,
        color: Option<HexColor>,
        note: Option<String>,
        updated_at: DateTime<Utc>,
    ) {
        self.name = name;
        self.color = color;
        self.note = note;
        self.updated_at = updated_at;
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }

    pub fn set_path(&mut self, path: PathBuf, present: bool, updated_at: DateTime<Utc>) {
        if present {
            self.paths.insert(SavedPath(path.components().collect()));
        } else {
            self.paths.remove(path.as_path());
        }
        self.updated_at = updated_at;
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tag {
    items: Vec<TagItem>,
    by_path: OnceLock<HashMap<PathBuf, Vec<usize>>>,
}

impl Tag {
    pub(crate) fn from_items(items: Vec<TagItem>) -> Self {
        Self {
            items,
            ..Self::default()
        }
    }

    // 标签顺序与侧栏一致。修改成员关系后在首次查询时重建。
    pub fn for_path(&self, path: &Path) -> impl Iterator<Item = &TagItem> {
        let index = self.by_path.get_or_init(|| {
            let mut index = HashMap::<_, Vec<_>>::new();
            for (i, item) in self.items.iter().enumerate() {
                for path in &item.paths {
                    index.entry(path.0.clone()).or_default().push(i);
                }
            }
            index
        });
        index
            .get(path)
            .into_iter()
            .flatten()
            .map(|&i| &self.items[i])
    }

    pub fn items(&self) -> &[TagItem] {
        &self.items
    }

    pub fn get(&self, id: Uuid) -> Option<&TagItem> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut TagItem> {
        self.by_path.take();
        self.items.iter_mut().find(|item| item.id == id)
    }

    pub fn insert(&mut self, tag: TagItem) {
        self.by_path.take();
        self.items.push(tag);
    }

    pub fn remove(&mut self, id: Uuid) {
        self.by_path.take();
        self.items.retain(|item| item.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_index_tracks_mutations() {
        let mut tags = Tag::default();
        let path = Path::new("/a");
        let mut first = TagItem::new("A".into(), None, None);
        first.set_path(path.into(), true, Utc::now());
        let id = first.id;
        tags.insert(first);
        assert_eq!(tags.for_path(path).count(), 1);
        let mut second = TagItem::new("B".into(), None, None);
        second.set_path(path.into(), true, Utc::now());
        tags.insert(second);
        assert_eq!(
            tags.for_path(path)
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        tags.get_mut(id)
            .unwrap()
            .set_path(path.into(), false, Utc::now());
        assert_eq!(tags.for_path(path).count(), 1);
        tags.remove(tags.items()[1].id);
        assert_eq!(tags.for_path(path).count(), 0);
    }
}
