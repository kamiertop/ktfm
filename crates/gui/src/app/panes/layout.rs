use settings::config::tab::{PaneColumn, SplitLayout};

use super::{MAX_COLUMNS, MAX_PANES};

pub(in crate::app) struct PaneLayout {
    pub(in crate::app) columns: Vec<PaneColumn>,
}

impl Default for PaneLayout {
    fn default() -> Self {
        Self {
            columns: vec![PaneColumn::default()],
        }
    }
}

impl PaneLayout {
    pub(in crate::app) fn restore(columns: Vec<PaneColumn>, count: usize) -> Option<Self> {
        if columns.is_empty()
            || columns.len() > MAX_COLUMNS
            || count > MAX_PANES
            || columns.iter().any(|column| {
                !(1..=2).contains(&column.rows)
                    || column
                        .row_panes
                        .iter()
                        .any(|count| !(1..=MAX_COLUMNS).contains(count))
            })
        {
            return None;
        }
        let mut layout = Self { columns };
        if layout.pane_count() != count {
            return None;
        }
        let width_sum: f32 = layout.columns.iter().map(|column| column.width_ratio).sum();
        if !width_sum.is_finite()
            || width_sum <= 0.
            || layout.columns.iter().any(|column| column.width_ratio < 0.)
        {
            layout.equalize_columns();
        } else {
            for column in &mut layout.columns {
                column.width_ratio /= width_sum;
            }
        }
        for column in &mut layout.columns {
            column.top_ratio = if column.top_ratio.is_finite() {
                column.top_ratio.clamp(0., 1.)
            } else {
                0.5
            };
        }
        Some(layout)
    }

    fn pane_count(&self) -> usize {
        self.columns.iter().map(PaneColumn::pane_count).sum()
    }

    pub(super) fn pane_column(&self, pane: usize) -> (usize, usize) {
        let mut start = 0;
        for (index, column) in self.columns.iter().enumerate() {
            if pane < start + column.pane_count() {
                return (index, start);
            }
            start += column.pane_count();
        }
        unreachable!("窗格属于某一列")
    }

    // 返回列、行以及该行在窗格列表中的起始位置。
    pub(super) fn pane_row(&self, pane: usize) -> (usize, usize, usize) {
        let (column, start) = self.pane_column(pane);
        let top_count = self.columns[column].row_panes[0];
        if pane < start + top_count {
            (column, 0, start)
        } else {
            (column, 1, start + top_count)
        }
    }

    pub(super) fn can_split(&self, active: usize, layout: SplitLayout) -> bool {
        if self.pane_count() >= MAX_PANES {
            return false;
        }
        let (column, row, _) = self.pane_row(active);
        let column = &self.columns[column];
        match layout {
            SplitLayout::SideBySide if column.rows == 2 || column.row_panes[row] > 1 => {
                column.row_panes[row] < MAX_COLUMNS
            }
            SplitLayout::SideBySide => self.columns.len() < MAX_COLUMNS,
            SplitLayout::Stacked => column.rows == 1,
        }
    }

    /// 优先向右分屏，当前行已满时尝试向下分屏。
    pub(super) fn open_split_layout(&self, active: usize) -> Option<SplitLayout> {
        [SplitLayout::SideBySide, SplitLayout::Stacked]
            .into_iter()
            .find(|layout| self.can_split(active, *layout))
    }

    fn equalize_columns(&mut self) {
        // 最多三列，列数可精确转换为 f32。
        #[allow(clippy::cast_precision_loss)]
        let width = 1. / self.columns.len() as f32;
        for column in &mut self.columns {
            column.width_ratio = width;
        }
    }

    // 关闭活动窗格时先选同行的相邻窗格，再选同列另一行，最后才跨列。
    pub(super) fn close_pane(&mut self, index: usize, active: usize) -> Option<usize> {
        if self.pane_count() <= 1 {
            return None;
        }
        let (column, row, start) = self.pane_row(index);
        let layout = &self.columns[column];
        let count = layout.row_panes[row];
        let next = if index != active {
            active
        } else if count > 1 {
            if index + 1 < start + count {
                index + 1
            } else {
                index - 1
            }
        } else if layout.rows == 2 {
            self.neighbor(index, SplitLayout::Stacked, row == 0)?
        } else {
            self.neighbor(
                index,
                SplitLayout::SideBySide,
                column + 1 < self.columns.len(),
            )?
        };
        self.remove_pane(column, row);
        Some(next - usize::from(next > index))
    }

    fn remove_pane(&mut self, column: usize, row: usize) {
        let layout = &mut self.columns[column];
        if layout.row_panes[row] > 1 {
            layout.row_panes[row] -= 1;
            layout.row_ratios[row] = [0.; 3];
        } else if layout.rows == 2 {
            collapse_rows(layout, 1 - row);
        } else {
            self.columns.remove(column);
            self.equalize_columns();
        }
    }

    pub(super) fn neighbor(
        &self,
        active: usize,
        layout: SplitLayout,
        forward: bool,
    ) -> Option<usize> {
        let (column, row, start) = self.pane_row(active);
        let position = active - start;
        let current = &self.columns[column];
        let offset = if forward { 1 } else { -1 };
        Some(match layout {
            SplitLayout::Stacked => {
                if current.rows != 2 || row == usize::from(forward) {
                    return None;
                }
                let other_start = if forward {
                    start + current.row_panes[0]
                } else {
                    start - current.row_panes[0]
                };
                other_start + position.min(current.row_panes[1 - row] - 1)
            }
            SplitLayout::SideBySide => {
                if let Some(next) = position.checked_add_signed(offset)
                    && next < current.row_panes[row]
                {
                    return Some(start + next);
                }
                let next = column
                    .checked_add_signed(offset)
                    .filter(|&next| next < self.columns.len())?;
                let target = &self.columns[next];
                let next_start: usize = self.columns[..next]
                    .iter()
                    .map(PaneColumn::pane_count)
                    .sum();
                let target_row = row.min(target.rows - 1);
                let row_start = if target_row == 0 {
                    next_start
                } else {
                    next_start + target.row_panes[0]
                };
                row_start
                    + if forward {
                        0
                    } else {
                        target.row_panes[target_row] - 1
                    }
            }
        })
    }

    pub(super) fn split(&mut self, active: usize, layout: SplitLayout, forward: bool) -> usize {
        self.split_at(active, layout, forward, false)
    }

    pub(super) fn split_adjacent(
        &mut self,
        active: usize,
        layout: SplitLayout,
        forward: bool,
    ) -> usize {
        self.split_at(active, layout, forward, true)
    }

    fn split_at(
        &mut self,
        active: usize,
        layout: SplitLayout,
        forward: bool,
        adjacent: bool,
    ) -> usize {
        let (column, row, start) = self.pane_row(active);
        match layout {
            SplitLayout::SideBySide
                if self.columns[column].rows == 2 || self.columns[column].row_panes[row] > 1 =>
            {
                let count = &mut self.columns[column].row_panes[row];
                let index = active + usize::from(forward);
                *count += 1;
                self.columns[column].row_ratios[row] = [0.; 3];
                index
            }
            SplitLayout::SideBySide => {
                let (column, index) = match (forward, adjacent) {
                    (true, true) => (column + 1, start + self.columns[column].pane_count()),
                    (true, false) => (self.columns.len(), self.pane_count()),
                    (false, _) => (column, start),
                };
                self.columns.insert(column, PaneColumn::default());
                self.equalize_columns();
                index
            }
            SplitLayout::Stacked => {
                let column = &mut self.columns[column];
                column.rows = 2;
                column.top_ratio = 0.5;
                if forward {
                    start + column.row_panes[0]
                } else {
                    column.row_panes.swap(0, 1);
                    column.row_ratios.swap(0, 1);
                    start
                }
            }
        }
    }
}

fn collapse_rows(column: &mut PaneColumn, row: usize) {
    column.rows = 1;
    column.row_panes = [column.row_panes[row], 1];
    column.row_ratios = [column.row_ratios[row], [0.; 3]];
}

#[cfg(test)]
mod tests {
    use super::{PaneLayout, SplitLayout};

    #[test]
    fn closing_current_pane_preserves_other_splits_and_last_pane() {
        let mut layout = PaneLayout::default();
        layout.split(0, SplitLayout::SideBySide, true);
        layout.split(0, SplitLayout::Stacked, true);
        assert_eq!(layout.close_pane(1, 1), Some(0));
        assert_eq!(layout.pane_count(), 2);
        assert_eq!(layout.columns.len(), 2);
        assert_eq!(layout.close_pane(0, 0), Some(0));
        assert_eq!(layout.close_pane(0, 0), None);
        assert_eq!(layout.pane_count(), 1);
    }

    #[test]
    fn merging_neighbour_preserves_focused_pane() {
        let mut layout = PaneLayout::default();
        layout.split(0, SplitLayout::SideBySide, true);
        layout.split(0, SplitLayout::SideBySide, true);
        assert_eq!(layout.close_pane(0, 2), Some(1));
        assert_eq!(layout.close_pane(1, 1), Some(0));
    }

    #[test]
    fn opening_in_split_prefers_right_then_bottom_and_respects_limits() {
        use SplitLayout::{SideBySide, Stacked};
        let mut layout = PaneLayout::default();
        assert_eq!(layout.open_split_layout(0), Some(SideBySide));
        for _ in 1..super::MAX_COLUMNS {
            layout.split_adjacent(0, SideBySide, true);
        }
        assert_eq!(layout.open_split_layout(0), Some(Stacked));
        layout.split_adjacent(0, Stacked, true);
        for _ in 1..super::MAX_COLUMNS {
            layout.split_adjacent(0, SideBySide, true);
        }
        assert_eq!(layout.open_split_layout(0), None);
    }

    #[test]
    fn horizontal_split_only_changes_the_target_row() {
        use SplitLayout::{SideBySide, Stacked};

        for (active, counts) in [(0, [2, 1]), (1, [1, 2])] {
            let mut layout = PaneLayout::default();
            assert_eq!(layout.split(0, Stacked, true), 1);
            assert_eq!(layout.split(active, SideBySide, true), active + 1);
            assert_eq!(layout.columns.len(), 1);
            assert_eq!(layout.columns[0].row_panes, counts);
            assert_eq!(layout.neighbor(active, SideBySide, true), Some(active + 1));
            let (column, row, _) = layout.pane_row(active + 1);
            layout.remove_pane(column, row);
            assert_eq!(layout.columns[0].row_panes, [1, 1]);
            assert_eq!(layout.columns[0].rows, 2);
        }
    }

    #[test]
    fn removing_a_column_leaves_the_other_two_in_order() {
        let mut layout = PaneLayout::default();
        assert_eq!(layout.split(0, SplitLayout::SideBySide, true), 1);
        assert_eq!(layout.split(0, SplitLayout::SideBySide, true), 2);
        let (column, row, _) = layout.pane_row(1);
        layout.remove_pane(column, row);
        assert_eq!(layout.columns.len(), 2);
        assert_eq!(layout.neighbor(0, SplitLayout::SideBySide, true), Some(1));
    }

    #[test]
    fn dropping_to_the_right_inserts_before_an_existing_neighbor() {
        let mut layout = PaneLayout::default();
        assert_eq!(layout.split(0, SplitLayout::SideBySide, true), 1);
        assert_eq!(layout.split_adjacent(0, SplitLayout::SideBySide, true), 1);
        assert_eq!(layout.neighbor(0, SplitLayout::SideBySide, true), Some(1));
        assert_eq!(layout.neighbor(1, SplitLayout::SideBySide, true), Some(2));
    }
}
