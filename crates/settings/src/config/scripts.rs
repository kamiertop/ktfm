use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomAction {
    #[serde(default)]
    pub id: Uuid,
    pub enabled: bool,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub target: Target,
    pub extensions: Vec<String>,
}

impl Default for CustomAction {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            enabled: true,
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            target: Target::Any,
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    #[default]
    Any,
    File,
    Directory,
}

impl CustomAction {
    pub fn matches(&self, path: &Path, directory: bool) -> bool {
        if !self.enabled || self.name.trim().is_empty() || self.command.trim().is_empty() {
            return false;
        }
        if directory {
            return self.target != Target::File && self.extensions.is_empty();
        }
        self.target != Target::Directory
            && (self.extensions.is_empty()
                || path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        self.extensions
                            .iter()
                            .any(|item| item.eq_ignore_ascii_case(ext))
                    }))
    }
}

/// 仅合并用户动过的脚本。两边同时重排且结果不同，或者同一条被改写时报告冲突。
pub fn merge(
    base: &[CustomAction],
    draft: &[CustomAction],
    latest: &[CustomAction],
) -> Option<Vec<CustomAction>> {
    let mut result = latest.to_vec();
    for old in base {
        let edited = draft.iter().find(|a| a.id == old.id);
        if edited == Some(old) {
            continue;
        }
        let current = latest.iter().find(|a| a.id == old.id);
        if current == edited {
            continue;
        }
        if current != Some(old) {
            return None;
        }
        let i = result.iter().position(|a| a.id == old.id)?;
        if let Some(action) = edited {
            result[i] = action.clone();
        } else {
            result.remove(i);
        }
    }
    for added in draft.iter().filter(|a| !base.iter().any(|b| b.id == a.id)) {
        if result.iter().any(|a| a.id == added.id) {
            return None;
        }
        result.push(added.clone());
    }
    let order = |list: &[CustomAction]| {
        list.iter()
            .map(|a| a.id)
            .filter(|id| {
                [base, draft, latest]
                    .iter()
                    .all(|l| l.iter().any(|a| a.id == *id))
            })
            .collect::<Vec<_>>()
    };
    let (before, desired, disk) = (order(base), order(draft), order(latest));
    if before != desired && desired != disk {
        if before != disk {
            return None;
        }
        let mut ordered = desired
            .iter()
            .map(|id| result.iter().find(|a| a.id == *id).cloned())
            .collect::<Option<Vec<_>>>()?
            .into_iter();
        for item in &mut result {
            if desired.contains(&item.id) {
                *item = ordered.next()?;
            }
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_edits_survive_reordering() {
        let base = [CustomAction::default(), CustomAction::default()];
        let mut draft = base.clone();
        draft[0].enabled = false;
        let mut disk = base.clone();
        disk[1].name = "changed".into();
        disk.swap(0, 1);
        let result = merge(&base, &draft, &disk).unwrap();
        assert_eq!(result[0].name, "changed");
        assert!(!result[1].enabled);
        disk[1].command = "other".into();
        assert_eq!(merge(&base, &draft, &disk), None);
    }
    #[test]
    fn filter_by_type_extension_and_enabled() {
        let mut action = CustomAction {
            name: "转换".into(),
            command: "convert".into(),
            extensions: vec!["jpg".into()],
            ..CustomAction::default()
        };
        let path = Path::new("/tmp/test.JPG");
        assert!(action.matches(path, false));
        assert!(!action.matches(path, true));
        action.enabled = false;
        assert!(!action.matches(path, false));
    }
}
