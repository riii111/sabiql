use std::ops::Range;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::model::app_state::AppState;
use crate::app::model::explain_context::{CompareSlot, ExplainLineLayout};
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::model::shared::render_output::ExplainViewport;
use crate::domain::DatabaseType;
use crate::domain::explain_plan::{self, ComparisonVerdict};
use crate::primitives::atoms::yank_flash_style;
use crate::primitives::utils::text_utils::truncate_to_width_with;
use crate::theme::ThemePalette;

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    now: Instant,
    theme: &ThemePalette,
) -> ExplainViewport {
    let flash_style = (state.explain.can_yank_compare()
        && state.flash_timers.is_active(FlashId::SqlModal, now))
    .then(|| yank_flash_style(theme));
    let (left, right) = state.explain.compare_slots();
    let scroll_offset = state.explain.compare_scroll_offset();

    let cached = state.explain.compare_line_layout(area.width);
    let window = cached.map_or(0..usize::MAX, |layout| {
        let offset = scroll_offset.min(layout.max_scroll(area.height));
        let (start, _) = layout.position(offset);
        start..start.saturating_add(usize::from(area.height))
    });
    let first_built = window.start;
    let mut rows = CompareRows::new(window, flash_style);
    if let (Some(l), Some(r)) = (left, right) {
        render_verdict_section(&mut rows, l, r, area.width, theme);
    }
    if area.width >= 60 {
        render_slot_columns(&mut rows, left, right, area.width, theme);
    } else {
        render_slot_stacked(&mut rows, left, right, theme);
    }

    let layout = cached.cloned().unwrap_or_else(|| {
        ExplainLineLayout::new(
            area.width,
            rows.lines
                .iter()
                .cloned()
                .map(|line| super::scroll::measure_line(line, area.width)),
        )
    });
    let max_scroll = layout.max_scroll(area.height);
    let (first_line, wrapped_offset) = layout.position(scroll_offset.min(max_scroll));
    let start = first_line - first_built;
    let end = (start + usize::from(area.height)).min(rows.lines.len());
    rows.lines.truncate(end);
    rows.lines.drain(..start);

    frame
        .buffer_mut()
        .set_style(area, Style::default().fg(theme.semantic.text.primary));
    super::scroll::render_lines(frame, area, rows.lines, wrapped_offset);
    ExplainViewport { layout, max_scroll }
}

struct CompareRows {
    lines: Vec<Line<'static>>,
    flash_style: Option<Style>,
    window: Range<usize>,
    next: usize,
}

impl CompareRows {
    fn new(window: Range<usize>, flash_style: Option<Style>) -> Self {
        Self {
            lines: Vec::new(),
            flash_style,
            window,
            next: 0,
        }
    }

    fn push(&mut self, flashable: bool, build: impl FnOnce() -> Line<'static>) {
        if self.window.contains(&self.next) {
            let mut line = build();
            if flashable && let Some(style) = self.flash_style {
                line = line.style(style);
            }
            self.lines.push(line);
        }
        self.next += 1;
    }

    fn full(&self) -> bool {
        self.next >= self.window.end
    }
}

// ── Verdict (only when both slots are populated) ─────────────────────────────

fn render_verdict_section(
    rows: &mut CompareRows,
    left: &CompareSlot,
    right: &CompareSlot,
    width: u16,
    theme: &ThemePalette,
) {
    let result = explain_plan::compare_plans(&left.plan, &right.plan);

    let (verdict_label, verdict_style) = match result.verdict {
        ComparisonVerdict::Improved => (
            "\u{2193} Improved",
            Style::default()
                .fg(theme.semantic.status.success)
                .add_modifier(Modifier::BOLD),
        ),
        ComparisonVerdict::Worsened => (
            "\u{2191} Worsened",
            Style::default()
                .fg(theme.semantic.status.error)
                .add_modifier(Modifier::BOLD),
        ),
        ComparisonVerdict::Similar => (
            "\u{2248} Similar",
            Style::default()
                .fg(theme.semantic.text.accent)
                .add_modifier(Modifier::BOLD),
        ),
        ComparisonVerdict::Unavailable => (
            "Comparison unavailable",
            Style::default()
                .fg(theme.semantic.text.muted)
                .add_modifier(Modifier::BOLD),
        ),
    };

    rows.push(false, || Line::raw(""));
    rows.push(true, || {
        Line::from(Span::styled(format!(" {verdict_label}"), verdict_style))
    });
    rows.push(false, || Line::raw(""));

    for reason in &result.reasons {
        rows.push(true, || {
            Line::from(vec![
                Span::styled(
                    "  \u{2022} ",
                    Style::default().fg(theme.semantic.text.muted),
                ),
                Span::styled(
                    reason.clone(),
                    Style::default().fg(theme.semantic.text.primary),
                ),
            ])
        });
    }
    if !result.reasons.is_empty() {
        rows.push(false, || Line::raw(""));
    }

    let sep = "\u{2500}".repeat(width.saturating_sub(2) as usize);
    rows.push(false, || {
        Line::styled(format!(" {sep}"), theme.modal_border_style())
    });
    rows.push(false, || Line::raw(""));
}

// ── Side-by-side slot columns (shared across all states) ─────────────────────

fn render_slot_columns(
    rows: &mut CompareRows,
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    total_width: u16,
    theme: &ThemePalette,
) {
    let half = (total_width.saturating_sub(3) / 2) as usize;
    let sep = Span::styled(" \u{2502} ", theme.modal_border_style());

    let active_header = Style::default()
        .fg(theme.semantic.text.accent)
        .add_modifier(Modifier::BOLD);
    let empty_header = Style::default()
        .fg(theme.semantic.text.dim)
        .add_modifier(Modifier::BOLD);

    let left_label = match left {
        Some(s) => format!(" {}", s.source.label()),
        None => " Previous".to_string(),
    };
    let right_label = match right {
        Some(s) => format!(" {}", s.source.label()),
        None => " Latest".to_string(),
    };

    rows.push(false, || {
        Line::from(vec![
            Span::styled(
                pad_or_truncate(&left_label, half),
                if left.is_some() {
                    active_header
                } else {
                    empty_header
                },
            ),
            sep.clone(),
            Span::styled(
                pad_or_truncate(&right_label, half),
                if right.is_some() {
                    active_header
                } else {
                    empty_header
                },
            ),
        ])
    });

    let detail_style = Style::default().fg(theme.semantic.text.muted);
    let placeholder_style = Style::default().fg(theme.semantic.text.placeholder);

    let left_detail = slot_detail_text(left);
    let right_detail = slot_detail_text(right);

    rows.push(false, || {
        Line::from(vec![
            Span::styled(
                pad_or_truncate(&left_detail, half),
                if left.is_some() {
                    detail_style
                } else {
                    placeholder_style
                },
            ),
            sep.clone(),
            Span::styled(
                pad_or_truncate(&right_detail, half),
                if right.is_some() {
                    detail_style
                } else {
                    placeholder_style
                },
            ),
        ])
    });

    let thin_sep = "\u{2500}".repeat(half.saturating_sub(1));
    rows.push(false, || {
        Line::from(vec![
            Span::styled(
                format!(" {thin_sep}"),
                Style::default().fg(theme.semantic.text.dim),
            ),
            sep.clone(),
            Span::styled(
                format!(" {thin_sep}"),
                Style::default().fg(theme.semantic.text.dim),
            ),
        ])
    });

    let dim_style = Style::default().fg(theme.semantic.text.dim);

    let mut left_lines = left.into_iter().flat_map(|s| s.plan.raw_text.lines());
    let mut right_lines = right.into_iter().flat_map(|s| s.plan.raw_text.lines());
    while !rows.full() {
        let (l, r) = (left_lines.next(), right_lines.next());
        if l.is_none() && r.is_none() {
            break;
        }
        rows.push(true, || {
            let mut row_spans = vec![Span::styled(" ".to_string(), dim_style)];
            row_spans.extend(super::plan_highlight::highlight_truncated(
                l.unwrap_or_default(),
                half.saturating_sub(1),
                theme,
            ));
            row_spans.push(sep.clone());
            row_spans.push(Span::styled(" ".to_string(), dim_style));
            row_spans.extend(super::plan_highlight::highlight_truncated(
                r.unwrap_or_default(),
                half.saturating_sub(1),
                theme,
            ));
            Line::from(row_spans)
        });
    }
}

// ── Stacked layout (narrow terminals) ────────────────────────────────────────

fn render_slot_stacked(
    rows: &mut CompareRows,
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    theme: &ThemePalette,
) {
    let header_style = Style::default()
        .fg(theme.semantic.text.accent)
        .add_modifier(Modifier::BOLD);
    let badge_style = Style::default().fg(theme.semantic.text.muted);

    render_stacked_slot(rows, left, " Previous", header_style, badge_style, theme);
    rows.push(false, || Line::raw(""));
    render_stacked_slot(rows, right, " Latest", header_style, badge_style, theme);
}

fn render_stacked_slot(
    rows: &mut CompareRows,
    slot: Option<&CompareSlot>,
    empty_label: &str,
    active_style: Style,
    badge_style: Style,
    theme: &ThemePalette,
) {
    if let Some(s) = slot {
        rows.push(false, || {
            Line::from(Span::styled(format!(" {}", s.source.label()), active_style))
        });
        rows.push(false, || {
            Line::from(Span::styled(slot_detail_text(Some(s)), badge_style))
        });
        for line in s.plan.raw_text.lines() {
            if rows.full() {
                break;
            }
            rows.push(true, || {
                super::plan_highlight::highlight_plan_line(line, theme)
            });
        }
    } else {
        rows.push(false, || {
            Line::from(Span::styled(
                empty_label.to_string(),
                Style::default()
                    .fg(theme.semantic.text.dim)
                    .add_modifier(Modifier::BOLD),
            ))
        });
        rows.push(false, || {
            Line::from(Span::styled(
                "  Run EXPLAIN again to compare",
                Style::default().fg(theme.semantic.text.placeholder),
            ))
        });
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

fn slot_detail_text(slot: Option<&CompareSlot>) -> String {
    match slot {
        Some(s) => {
            let time_secs = s.plan.execution_secs();
            let summary = format!(" {}  ({:.2}s)", mode_label(s.plan.is_analyze), time_secs);
            let shows_actual_metrics = match s.database_type {
                DatabaseType::MySQL => s.plan.is_analyze,
                DatabaseType::PostgreSQL | DatabaseType::SQLite => false,
            };
            if shows_actual_metrics {
                format!(
                    "{summary}  {}",
                    super::explain::format_actual_metrics(Some(&s.plan))
                )
            } else {
                summary
            }
        }
        None => " Run EXPLAIN again".to_string(),
    }
}

fn mode_label(is_analyze: bool) -> &'static str {
    if is_analyze { "ANALYZE" } else { "EXPLAIN" }
}

pub(super) fn pad_or_truncate(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;

    // Truncation can land short of `width` (a 2-cell char may not fit the
    // last cell), so pad the remainder to keep side-by-side columns aligned
    let truncated = truncate_to_width_with(s, width, "\u{2026}");
    let pad = width.saturating_sub(UnicodeWidthStr::width(truncated.as_str()));
    format!("{truncated}{}", " ".repeat(pad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::model::explain_context::SlotSource;
    use crate::domain::explain_plan::ExplainPlan;
    use crate::theme::DEFAULT_THEME;

    mod pad_or_truncate_tests {
        use super::super::pad_or_truncate;
        use rstest::rstest;
        use unicode_width::UnicodeWidthStr;

        #[rstest]
        #[case("abc", 5, "abc  ")]
        #[case("abcdef", 5, "abcd\u{2026}")]
        #[case("日本語テスト", 5, "日本\u{2026}")]
        #[case("日本語", 4, "日\u{2026} ")]
        fn fills_exact_display_width(
            #[case] input: &str,
            #[case] width: usize,
            #[case] expected: &str,
        ) {
            let result = pad_or_truncate(input, width);

            assert_eq!(result, expected);
            assert_eq!(UnicodeWidthStr::width(result.as_str()), width);
        }
    }

    fn sample_slot(label: SlotSource, plan: &str) -> CompareSlot {
        CompareSlot {
            plan: ExplainPlan {
                raw_text: plan.to_string(),
                top_node_type: Some("Seq Scan".to_string()),
                total_cost: Some(10.0),
                estimated_rows: Some(1.0),
                actual_start_ms: None,
                actual_end_ms: None,
                actual_rows: None,
                loops: None,
                is_analyze: false,
                execution_time_ms: 250,
            },
            database_type: DatabaseType::PostgreSQL,
            full_query: "SELECT 1".to_string(),
            source: label,
        }
    }

    #[test]
    fn stacked_compare_flashes_only_plan_content_rows() {
        let left = sample_slot(
            SlotSource::AutoPrevious,
            "Seq Scan on users  (cost=0.00..10.00 rows=1 width=32)\n  Filter: (id > 1)",
        );
        let right = sample_slot(
            SlotSource::AutoLatest,
            "Index Scan using users_pkey on users  (cost=0.00..5.00 rows=1 width=32)",
        );

        let flash = yank_flash_style(&DEFAULT_THEME);
        let mut rows = CompareRows::new(0..usize::MAX, Some(flash));
        render_slot_stacked(&mut rows, Some(&left), Some(&right), &DEFAULT_THEME);

        let rendered: Vec<String> = rows
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();

        assert_eq!(
            rows.lines
                .iter()
                .map(|line| line.style == flash)
                .collect::<Vec<_>>(),
            vec![false, false, true, true, false, false, false, true]
        );
        assert!(rendered[0].contains("Previous"));
        assert!(rendered[1].contains("EXPLAIN"));
        assert!(rendered[2].contains("Seq Scan on users"));
        assert!(rendered[3].contains("Filter:"));
        assert!(rendered[4].is_empty());
        assert!(rendered[5].contains("Latest"));
        assert!(rendered[6].contains("EXPLAIN"));
        assert!(rendered[7].contains("Index Scan using users_pkey"));
    }

    #[test]
    fn stacked_compare_empty_slot_does_not_flash() {
        let flash = yank_flash_style(&DEFAULT_THEME);
        let mut rows = CompareRows::new(0..usize::MAX, Some(flash));
        render_slot_stacked(&mut rows, None, None, &DEFAULT_THEME);

        assert!(rows.lines.iter().all(|line| line.style != flash));
    }

    #[test]
    fn mysql_analyze_slot_summary_shows_actual_metrics() {
        let mut slot = sample_slot(SlotSource::AutoLatest, "plan");
        slot.database_type = DatabaseType::MySQL;
        slot.plan.is_analyze = true;
        slot.plan.actual_start_ms = Some(0.01);
        slot.plan.actual_end_ms = Some(0.5);
        slot.plan.actual_rows = Some(95.0);
        slot.plan.loops = Some(2);

        let summary = slot_detail_text(Some(&slot));

        assert!(summary.contains("Actual: time=0.010..0.500 ms rows=95 loops=2"));
    }

    #[test]
    fn mysql_analyze_slot_summary_marks_missing_actual_metrics_unavailable() {
        let mut slot = sample_slot(SlotSource::AutoLatest, "plan");
        slot.database_type = DatabaseType::MySQL;
        slot.plan.is_analyze = true;

        assert!(slot_detail_text(Some(&slot)).contains("Actual: unavailable"));
    }

    #[rstest::rstest]
    #[case::postgres_analyze(DatabaseType::PostgreSQL, true, " ANALYZE  (0.25s)")]
    #[case::mysql_explain(DatabaseType::MySQL, false, " EXPLAIN  (0.25s)")]
    fn slot_summary_omits_actual_metrics_outside_mysql_analyze(
        #[case] database_type: DatabaseType,
        #[case] is_analyze: bool,
        #[case] expected: &str,
    ) {
        let mut slot = sample_slot(SlotSource::AutoLatest, "plan");
        slot.database_type = database_type;
        slot.plan.is_analyze = is_analyze;
        slot.plan.actual_start_ms = Some(0.01);
        slot.plan.actual_end_ms = Some(0.5);
        slot.plan.actual_rows = Some(95.0);
        slot.plan.loops = Some(2);

        assert_eq!(slot_detail_text(Some(&slot)), expected);
    }
}
