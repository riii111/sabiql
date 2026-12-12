use std::sync::Arc;

use crate::domain::DatabaseType;
use crate::domain::explain_plan::{self, ExplainPlan};
use crate::model::shared::render_output::ExplainViewport;
use crate::model::shared::scroll::ScrollOffset;
use crate::model::sql_editor::modal::sql_modal_visible_rows;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotSource {
    AutoPrevious,
    AutoLatest,
}

impl SlotSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AutoPrevious => "Previous",
            Self::AutoLatest => "Latest",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompareSlot {
    pub plan: ExplainPlan,
    pub database_type: DatabaseType,
    pub full_query: String,
    pub source: SlotSource,
}

#[derive(Debug, Clone, Default)]
enum ExplainSurface {
    #[default]
    Empty,
    Current,
    Error(String),
}

/// Cumulative visual row counts for logical lines rendered at one terminal width.
#[derive(Debug, Clone)]
pub struct ExplainLineLayout {
    width: u16,
    row_ends: Arc<[usize]>,
}

impl ExplainLineLayout {
    pub fn new(width: u16, line_heights: impl IntoIterator<Item = usize>) -> Self {
        let mut rows: usize = 0;
        let row_ends = line_heights
            .into_iter()
            .map(|height| {
                rows = rows.saturating_add(height);
                rows
            })
            .collect();
        Self { width, row_ends }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn max_scroll(&self, height: u16) -> usize {
        if height == 0 || self.width == 0 {
            return 0;
        }
        self.row_ends
            .last()
            .copied()
            .unwrap_or(0)
            .saturating_sub(usize::from(height))
    }

    /// Locate the logical line and the wrapped row at the top of the viewport.
    pub fn position(&self, offset: usize) -> (usize, usize) {
        let line = self.row_ends.partition_point(|&end| end <= offset);
        let start = line.checked_sub(1).map_or(0, |i| self.row_ends[i]);
        (line, offset.saturating_sub(start))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExplainContext {
    surface: ExplainSurface,
    pub(crate) scroll_offset: ScrollOffset,

    pub(crate) left: Option<CompareSlot>,
    pub(crate) right: Option<CompareSlot>,
    pub(crate) compare_scroll_offset: ScrollOffset,

    plan_viewport: Option<ExplainViewport>,
    compare_viewport: Option<ExplainViewport>,
    pub(crate) confirm_scroll_offset: ScrollOffset,
    confirm_viewport: Option<ExplainViewport>,
}

impl ExplainContext {
    pub fn plan_text(&self) -> Option<&str> {
        self.current_plan().map(|plan| plan.raw_text.as_str())
    }

    pub fn plan_query_snippet(&self) -> Option<&str> {
        self.current_slot()
            .map(|slot| slot.full_query.lines().next().unwrap_or(""))
    }

    pub fn current_plan(&self) -> Option<&ExplainPlan> {
        self.current_slot().map(|slot| &slot.plan)
    }

    pub fn error(&self) -> Option<&str> {
        match &self.surface {
            ExplainSurface::Error(error) => Some(error),
            ExplainSurface::Empty | ExplainSurface::Current => None,
        }
    }

    pub fn is_analyze(&self) -> bool {
        self.current_plan().is_some_and(|plan| plan.is_analyze)
    }

    pub fn execution_time_ms(&self) -> u64 {
        self.current_plan().map_or(0, |plan| plan.execution_time_ms)
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset.get()
    }

    pub fn compare_slots(&self) -> (Option<&CompareSlot>, Option<&CompareSlot>) {
        (self.left.as_ref(), self.right.as_ref())
    }

    pub fn can_yank_compare(&self) -> bool {
        self.left.is_some() && self.right.is_some()
    }

    pub fn compare_scroll_offset(&self) -> usize {
        self.compare_scroll_offset.get()
    }

    pub fn confirm_scroll_offset(&self) -> usize {
        self.confirm_scroll_offset.get()
    }

    pub fn set_plan(
        &mut self,
        text: String,
        database_type: DatabaseType,
        is_analyze: bool,
        execution_time_ms: u64,
        query: &str,
    ) {
        self.plan_viewport = None;
        self.compare_viewport = None;
        let parsed = match database_type {
            DatabaseType::PostgreSQL | DatabaseType::SQLite => {
                explain_plan::parse_explain_text(&text, is_analyze, execution_time_ms)
            }
            DatabaseType::MySQL => {
                explain_plan::parse_mysql_tree_explain_text(&text, is_analyze, execution_time_ms)
            }
        };
        let new_slot = CompareSlot {
            plan: parsed,
            database_type,
            full_query: query.to_string(),
            source: SlotSource::AutoLatest,
        };

        // Auto-advance: right → left
        self.left = self.right.take().map(|mut s| {
            s.source = SlotSource::AutoPrevious;
            s
        });
        self.right = Some(new_slot);

        self.surface = ExplainSurface::Current;
        self.scroll_offset.set(0);
        self.compare_scroll_offset.set(0);
    }

    pub fn set_error(&mut self, error: String) {
        self.plan_viewport = None;
        self.surface = ExplainSurface::Error(error);
        self.scroll_offset.set(0);
    }

    pub fn plan_line_layout(&self, width: u16) -> Option<&ExplainLineLayout> {
        self.plan_viewport
            .as_ref()
            .map(|v| &v.layout)
            .filter(|l| l.width() == width)
    }

    pub fn compare_line_layout(&self, width: u16) -> Option<&ExplainLineLayout> {
        self.compare_viewport
            .as_ref()
            .map(|v| &v.layout)
            .filter(|l| l.width() == width)
    }

    pub(super) fn set_confirm_viewport(&mut self, viewport: ExplainViewport) {
        self.confirm_scroll_offset.clamp(viewport.max_scroll);
        self.confirm_viewport = Some(viewport);
    }

    pub(crate) fn reset_confirmation_viewport(&mut self) {
        self.confirm_scroll_offset.set(0);
        self.confirm_viewport = None;
    }

    pub(crate) fn confirmation_max_scroll(&self, fallback: usize) -> usize {
        self.confirm_viewport
            .as_ref()
            .map_or(fallback, |viewport| viewport.max_scroll)
    }

    pub(super) fn set_plan_viewport(&mut self, viewport: ExplainViewport) {
        self.scroll_offset.clamp(viewport.max_scroll);
        self.plan_viewport = Some(viewport);
    }

    pub(super) fn set_compare_viewport(&mut self, viewport: ExplainViewport) {
        self.compare_scroll_offset.clamp(viewport.max_scroll);
        self.compare_viewport = Some(viewport);
    }

    pub fn reset_for_new_run(&mut self) {
        let left = self.left.take();
        let right = self.right.take();

        *self = Self::default();

        self.left = left;
        self.right = right;
    }

    pub fn reset_for_connection_change(&mut self) {
        *self = Self::default();
    }

    pub fn line_count(&self) -> usize {
        self.plan_text()
            .or_else(|| self.error())
            .map_or(0, |text| text.lines().count())
    }

    // blank + verdict + blank + reasons(3) + blank + separator + blank + slot header + detail + thin_sep
    const COMPARE_HEADER_OVERHEAD_FULL: usize = 12;
    // slot header + query detail + thin_sep + plan lines (no verdict section)
    const COMPARE_HEADER_OVERHEAD_PARTIAL: usize = 3;

    pub fn compare_line_count(&self) -> usize {
        match (&self.left, &self.right) {
            (Some(l), Some(r)) => {
                let l_lines = l.plan.raw_text.lines().count();
                let r_lines = r.plan.raw_text.lines().count();
                Self::COMPARE_HEADER_OVERHEAD_FULL + l_lines.max(r_lines)
            }
            (Some(s), None) | (None, Some(s)) => {
                Self::COMPARE_HEADER_OVERHEAD_PARTIAL + s.plan.raw_text.lines().count()
            }
            (None, None) => 0,
        }
    }

    pub fn modal_inner_height(terminal_height: u16) -> usize {
        sql_modal_visible_rows(terminal_height)
    }

    pub fn plan_max_scroll(&self, terminal_height: u16) -> usize {
        self.plan_viewport.as_ref().map_or_else(
            || {
                self.line_count()
                    .saturating_sub(Self::modal_inner_height(terminal_height))
            },
            |v| v.max_scroll,
        )
    }

    pub fn compare_max_scroll(&self, terminal_height: u16) -> usize {
        self.compare_viewport.as_ref().map_or_else(
            || {
                self.compare_line_count()
                    .saturating_sub(Self::modal_inner_height(terminal_height))
            },
            |v| v.max_scroll,
        )
    }

    fn current_slot(&self) -> Option<&CompareSlot> {
        match &self.surface {
            ExplainSurface::Current => self.right.as_ref(),
            ExplainSurface::Empty | ExplainSurface::Error(_) => None,
        }
    }
}

#[cfg(test)]
pub mod test_support {
    use super::{CompareSlot, ExplainContext};

    impl ExplainContext {
        #[doc(hidden)]
        pub fn left(&self) -> Option<&CompareSlot> {
            self.left.as_ref()
        }

        #[doc(hidden)]
        pub fn right(&self) -> Option<&CompareSlot> {
            self.right.as_ref()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_explain_sets_right_only() {
        let mut ctx = ExplainContext::default();

        ctx.set_plan(
            "Seq Scan  (cost=0.00..100.00 rows=10 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            42,
            "SELECT * FROM users",
        );

        assert!(ctx.left().is_none());
        assert!(ctx.right().is_some());
        assert_eq!(ctx.right().unwrap().plan.total_cost, Some(100.0));
        assert_eq!(
            ctx.plan_text(),
            Some("Seq Scan  (cost=0.00..100.00 rows=10 width=32)")
        );
        assert_eq!(ctx.plan_query_snippet(), Some("SELECT * FROM users"));
        assert!(!ctx.is_analyze());
        assert_eq!(ctx.execution_time_ms(), 42);
        assert_eq!(ctx.right().unwrap().source, SlotSource::AutoLatest);
    }

    #[test]
    fn mysql_plan_uses_tree_parser() {
        let mut ctx = ExplainContext::default();

        ctx.set_plan(
            "-> Table scan on users  (cost=1.25 rows=2.5)".to_string(),
            DatabaseType::MySQL,
            false,
            0,
            "SELECT * FROM users",
        );

        assert_eq!(ctx.right().unwrap().plan.total_cost, Some(1.25));
        assert_eq!(ctx.right().unwrap().plan.estimated_rows, Some(2.5));
    }

    #[test]
    fn mysql_analyze_continuation_metrics_reach_the_compare_slot() {
        let mut ctx = ExplainContext::default();

        ctx.set_plan(
            "-> Filter: (t3.i > 8)  (cost=0.75 rows=1.67)\n(actual time=0.0168..0.0182 rows=1 loops=1)"
                .to_string(),
            DatabaseType::MySQL,
            true,
            42,
            "SELECT * FROM t3 WHERE i > 8",
        );

        let plan = &ctx.right().unwrap().plan;
        assert_eq!(plan.actual_start_ms, Some(0.0168));
        assert_eq!(plan.actual_end_ms, Some(0.0182));
        assert_eq!(plan.actual_rows, Some(1.0));
        assert_eq!(plan.loops, Some(1));
    }

    #[test]
    fn second_explain_auto_advances_right_to_left() {
        let mut ctx = ExplainContext::default();
        ctx.set_plan(
            "Seq Scan  (cost=0.00..100.00 rows=10 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "SELECT * FROM users",
        );

        ctx.set_plan(
            "Index Scan  (cost=0.00..5.00 rows=1 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "SELECT * FROM users WHERE id = 1",
        );

        assert!(ctx.left().is_some());
        assert_eq!(ctx.left().unwrap().plan.total_cost, Some(100.0));
        assert_eq!(ctx.left().unwrap().source, SlotSource::AutoPrevious);
        assert_eq!(ctx.right().unwrap().plan.total_cost, Some(5.0));
        assert_eq!(ctx.right().unwrap().source, SlotSource::AutoLatest);
    }

    #[test]
    fn reset_preserves_compare_state() {
        let mut ctx = ExplainContext::default();
        ctx.set_plan(
            "A  (cost=0.00..100.00 rows=10 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "A",
        );
        ctx.set_plan(
            "B  (cost=0.00..50.00 rows=5 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "B",
        );
        ctx.scroll_offset.set(10);
        ctx.compare_scroll_offset.set(5);

        ctx.reset_for_new_run();

        assert!(ctx.plan_text().is_none());
        assert!(ctx.error().is_none());
        assert!(ctx.current_plan().is_none());
        assert_eq!(ctx.scroll_offset(), 0);
        assert_eq!(ctx.compare_scroll_offset(), 0);
        assert!(ctx.left().is_some());
        assert!(ctx.right().is_some());
    }

    #[test]
    fn connection_change_reset_clears_plan_and_compare() {
        let mut ctx = ExplainContext::default();
        ctx.set_plan(
            "A  (cost=0.00..100.00 rows=10 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "A",
        );
        ctx.set_plan(
            "B  (cost=0.00..50.00 rows=5 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "B",
        );
        ctx.set_error("stale error".to_string());
        assert!(ctx.plan_text().is_none());
        assert!(ctx.error().is_some());
        assert!(ctx.left().is_some());
        assert!(ctx.right().is_some());

        ctx.reset_for_connection_change();

        assert!(ctx.plan_text().is_none());
        assert!(ctx.error().is_none());
        assert!(ctx.left().is_none());
        assert!(ctx.right().is_none());
    }

    #[test]
    fn set_error_does_not_affect_compare_slots() {
        let mut ctx = ExplainContext::default();
        ctx.set_plan(
            "A  (cost=0.00..10.00 rows=1 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "A",
        );

        ctx.set_error("some error".to_string());

        assert!(ctx.plan_text().is_none());
        assert!(ctx.current_plan().is_none());
        assert!(ctx.right().is_some());
    }

    #[test]
    fn current_surface_derives_query_snippet_from_full_query_first_line() {
        let mut ctx = ExplainContext::default();

        ctx.set_plan(
            "Seq Scan  (cost=0.00..10.00 rows=1 width=32)".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "SELECT *\nFROM users\nWHERE id = 1",
        );

        assert_eq!(ctx.plan_query_snippet(), Some("SELECT *"));
    }

    #[test]
    fn line_count_with_plan() {
        let mut ctx = ExplainContext::default();
        ctx.set_plan(
            "line1\nline2\nline3".to_string(),
            DatabaseType::PostgreSQL,
            false,
            0,
            "Q",
        );

        assert_eq!(ctx.line_count(), 3);
    }

    #[test]
    fn line_count_with_error() {
        let mut ctx = ExplainContext::default();
        ctx.set_error("err1\nerr2".to_string());

        assert_eq!(ctx.line_count(), 2);
    }

    #[test]
    fn modal_inner_height_uses_shared_visible_rows_contract() {
        assert_eq!(ExplainContext::modal_inner_height(0), 8);
        assert_eq!(ExplainContext::modal_inner_height(1), 1);
    }
}
