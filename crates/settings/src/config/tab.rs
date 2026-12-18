use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::file_columns::FileColumn;
use super::view::ViewMode;
use super::workspace::SavedPath;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Location {
    Directory {
        path: SavedPath,
    },
    Tag {
        id: Uuid,
    },
    Recent,
    Trash,
    TrashFolder {
        root: SavedPath,
        relative: SavedPath,
        name: String,
    },
}

impl Location {
    pub fn directory(path: PathBuf) -> Self {
        Self::Directory {
            path: SavedPath(path),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabSession {
    #[serde(default)]
    pub pinned: bool,
    pub id: Uuid,
    pub columns: Vec<PaneColumn>,
    pub panes: Vec<PaneSession>,
    pub active_pane: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<TabSession>,
    pub active: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitLayout {
    #[default]
    SideBySide,
    Stacked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneSession {
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<(FileColumn, bool)>,
    pub location: Location,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<ViewMode>,
    #[serde(default)]
    pub zoom_step: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PaneColumn {
    pub rows: usize,
    pub width_ratio: f32,
    pub top_ratio: f32,
    #[serde(default = "single_pane_rows")]
    pub row_panes: [usize; 2],
    #[serde(default)]
    pub row_ratios: [[f32; 3]; 2],
}

fn single_pane_rows() -> [usize; 2] {
    [1; 2]
}

impl PaneColumn {
    pub fn pane_count(&self) -> usize {
        self.row_panes[..self.rows].iter().sum()
    }
}

impl Default for PaneColumn {
    fn default() -> Self {
        Self {
            rows: 1,
            width_ratio: 1.,
            top_ratio: 0.5,
            row_panes: single_pane_rows(),
            row_ratios: [[0.; 3]; 2],
        }
    }
}
