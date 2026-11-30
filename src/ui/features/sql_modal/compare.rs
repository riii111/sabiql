use std::time::Instant;
use std::{ops::Range, str::Lines};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::model::app_state::AppState;
use crate::app::model::explain_context::CompareSlot;
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::update::input::keymap::{HintSurface, KeyContext, sql_view_hints};
use crate::domain::DatabaseType;
use crate::domain::explain_plan::{self, ComparisonVerdict};
use crate::primitives::atoms::apply_yank_flash_masked;
use crate::primitives::utils::text_utils::truncate_to_width_with;
use crate::theme::ThemePalette;

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    now: Instant,
    theme: &ThemePalette,
) -> u16 {
    let can_yank = state.explain.can_yank_compare();
    let (left, right) = state.explain.compare_slots();
    let scroll_offset = state.explain.compare_scroll_offset();

    let layout = build_compare_line_layout(left, right, area.width, theme);
    let visible_range = visible_line_range(scroll_offset, layout.total, area.height.into());
    let mut lines = build_visible_lines(left, right, visible_range, &layout, theme);
    if layout.total == 0 {
        let explain_key = sql_view_hints(
            HintSurface::ExplainPlaceholder,
            &KeyContext::from_state(state),
        )
        .into_iter()
        .next()
        .map_or_else(String::new, |hint| hint.key);
        lines.push(
            Line::from(Span::styled(
                format!(" Run EXPLAIN ({explain_key}) to start comparing."),
                Style::default().fg(theme.semantic.text.placeholder),
            )),
            false,
        );
    }

    let (mut visible, visible_mask) = lines.into_parts();

    let flash_active = can_yank && state.flash_timers.is_active(FlashId::SqlModal, now);
    apply_yank_flash_masked(&mut visible, flash_active, &visible_mask, theme);

    frame.render_widget(
        Paragraph::new(visible)
            .style(Style::default().fg(theme.semantic.text.primary))
            .wrap(Wrap { trim: false }),
        area,
    );
    area.height
}

struct CompareLineLayout {
    wide: bool,
    width: u16,
    left_plan: usize,
    right_plan: usize,
    total: usize,
    verdict: Vec<HeaderLine>,
    wide_slot_headers: Vec<HeaderLine>,
    left_slot_headers: Vec<HeaderLine>,
    right_slot_headers: Vec<HeaderLine>,
}

struct HeaderLine {
    line: Line<'static>,
    can_flash: bool,
}

fn build_compare_line_layout(
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    width: u16,
    theme: &ThemePalette,
) -> CompareLineLayout {
    let left_plan = left.map_or(0, |slot| slot.plan.raw_text.lines().count());
    let right_plan = right.map_or(0, |slot| slot.plan.raw_text.lines().count());
    let wide = width >= 60;
    let verdict = match (left, right) {
        (Some(left), Some(right)) => build_verdict_header(left, right, width, theme),
        _ => Vec::new(),
    };

    let (wide_slot_headers, left_slot_headers, right_slot_headers, total) = if wide {
        let headers = build_wide_slot_headers(left, right, width, theme);
        let total = verdict.len() + headers.len() + left_plan.max(right_plan);
        (headers, Vec::new(), Vec::new(), total)
    } else {
        let left_headers = build_stacked_slot_header(left, " Previous", theme);
        let right_headers = build_stacked_slot_header(right, " Latest", theme);
        let total =
            verdict.len() + left_headers.len() + left_plan + 1 + right_headers.len() + right_plan;
        (Vec::new(), left_headers, right_headers, total)
    };

    CompareLineLayout {
        wide,
        width,
        left_plan,
        right_plan,
        total,
        verdict,
        wide_slot_headers,
        left_slot_headers,
        right_slot_headers,
    }
}

fn visible_line_range(scroll_offset: usize, total: usize, height: usize) -> Range<usize> {
    let start = scroll_offset.min(total.saturating_sub(height));
    start..start.saturating_add(height).min(total)
}

fn build_visible_lines(
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    visible_range: Range<usize>,
    layout: &CompareLineLayout,
    theme: &ThemePalette,
) -> VisibleLines {
    let mut lines = VisibleLines::new(visible_range);
    push_header_lines(&mut lines, &layout.verdict);
    if layout.wide {
        render_slot_columns(&mut lines, left, right, layout, theme);
    } else {
        render_slot_stacked(&mut lines, left, right, layout, theme);
    }

    lines
}

fn push_header_lines(lines: &mut VisibleLines, headers: &[HeaderLine]) {
    for header in headers {
        lines.push_header(header);
    }
}

struct VisibleLines {
    range: Range<usize>,
    position: usize,
    lines: Vec<Line<'static>>,
    flash_mask: Vec<bool>,
}

impl VisibleLines {
    fn new(range: Range<usize>) -> Self {
        Self {
            range,
            position: 0,
            lines: Vec::new(),
            flash_mask: Vec::new(),
        }
    }

    fn push(&mut self, line: Line<'static>, can_flash: bool) {
        if self.range.contains(&self.position) {
            self.lines.push(line);
            self.flash_mask.push(can_flash);
        }
        self.position = self.position.saturating_add(1);
    }

    fn push_header(&mut self, header: &HeaderLine) {
        if self.range.contains(&self.position) {
            self.lines.push(header.line.clone());
            self.flash_mask.push(header.can_flash);
        }
        self.position = self.position.saturating_add(1);
    }

    fn skip(&mut self, count: usize) {
        self.position = self.position.saturating_add(count);
    }

    fn visible_subrange(&self, line_count: usize) -> Range<usize> {
        let start = self
            .range
            .start
            .saturating_sub(self.position)
            .min(line_count);
        let end = self
            .range
            .end
            .saturating_sub(self.position)
            .min(line_count)
            .max(start);
        start..end
    }

    fn into_parts(self) -> (Vec<Line<'static>>, Vec<bool>) {
        (self.lines, self.flash_mask)
    }
}

fn push_empty(lines: &mut VisibleLines) {
    lines.push(Line::raw(""), false);
}

// Copied to clipboard — flash on yank
fn push_content(lines: &mut VisibleLines, line: Line<'static>) {
    lines.push(line, true);
}

// ── Verdict (only when both slots are populated) ─────────────────────────────

fn build_verdict_header(
    left: &CompareSlot,
    right: &CompareSlot,
    width: u16,
    theme: &ThemePalette,
) -> Vec<HeaderLine> {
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

    let mut headers = vec![
        HeaderLine {
            line: Line::raw(""),
            can_flash: false,
        },
        HeaderLine {
            line: Line::from(Span::styled(format!(" {verdict_label}"), verdict_style)),
            can_flash: true,
        },
        HeaderLine {
            line: Line::raw(""),
            can_flash: false,
        },
    ];

    let has_reasons = !result.reasons.is_empty();
    headers.extend(result.reasons.into_iter().map(|reason| HeaderLine {
        line: Line::from(vec![
            Span::styled(
                "  \u{2022} ",
                Style::default().fg(theme.semantic.text.muted),
            ),
            Span::styled(reason, Style::default().fg(theme.semantic.text.primary)),
        ]),
        can_flash: true,
    }));
    if has_reasons {
        headers.push(HeaderLine {
            line: Line::raw(""),
            can_flash: false,
        });
    }

    let sep = "\u{2500}".repeat(width.saturating_sub(2) as usize);
    headers.push(HeaderLine {
        line: Line::styled(format!(" {sep}"), theme.modal_border_style()),
        can_flash: false,
    });
    headers.push(HeaderLine {
        line: Line::raw(""),
        can_flash: false,
    });
    headers
}

// ── Side-by-side slot columns (shared across all states) ─────────────────────

fn build_wide_slot_headers(
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    total_width: u16,
    theme: &ThemePalette,
) -> Vec<HeaderLine> {
    let half = (total_width.saturating_sub(3) / 2) as usize;
    let sep = Span::styled(" \u{2502} ", theme.modal_border_style());
    let active_header = Style::default()
        .fg(theme.semantic.text.accent)
        .add_modifier(Modifier::BOLD);
    let empty_header = Style::default()
        .fg(theme.semantic.text.dim)
        .add_modifier(Modifier::BOLD);
    let left_label = left.map_or_else(
        || " Previous".to_string(),
        |s| format!(" {}", s.source.label()),
    );
    let right_label = right.map_or_else(
        || " Latest".to_string(),
        |s| format!(" {}", s.source.label()),
    );
    let detail_style = Style::default().fg(theme.semantic.text.muted);
    let placeholder_style = Style::default().fg(theme.semantic.text.placeholder);
    let thin_sep = "\u{2500}".repeat(half.saturating_sub(1));
    let dim_style = Style::default().fg(theme.semantic.text.dim);

    vec![
        HeaderLine {
            line: Line::from(vec![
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
            ]),
            can_flash: false,
        },
        HeaderLine {
            line: Line::from(vec![
                Span::styled(
                    pad_or_truncate(&slot_detail_text(left), half),
                    if left.is_some() {
                        detail_style
                    } else {
                        placeholder_style
                    },
                ),
                sep.clone(),
                Span::styled(
                    pad_or_truncate(&slot_detail_text(right), half),
                    if right.is_some() {
                        detail_style
                    } else {
                        placeholder_style
                    },
                ),
            ]),
            can_flash: false,
        },
        HeaderLine {
            line: Line::from(vec![
                Span::styled(format!(" {thin_sep}"), dim_style),
                sep,
                Span::styled(format!(" {thin_sep}"), dim_style),
            ]),
            can_flash: false,
        },
    ]
}

fn render_slot_columns(
    lines: &mut VisibleLines,
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    layout: &CompareLineLayout,
    theme: &ThemePalette,
) {
    let half = (layout.width.saturating_sub(3) / 2) as usize;
    let sep = Span::styled(" \u{2502} ", theme.modal_border_style());
    push_header_lines(lines, &layout.wide_slot_headers);

    let total_plan_lines = layout.left_plan.max(layout.right_plan);
    let visible_plan = lines.visible_subrange(total_plan_lines);
    lines.skip(visible_plan.start);
    let mut left_lines: Option<std::iter::Skip<Lines<'_>>> =
        left.map(|slot| slot.plan.raw_text.lines().skip(visible_plan.start));
    let mut right_lines: Option<std::iter::Skip<Lines<'_>>> =
        right.map(|slot| slot.plan.raw_text.lines().skip(visible_plan.start));
    let dim_style = Style::default().fg(theme.semantic.text.dim);

    for _ in visible_plan.clone() {
        let l = left_lines.as_mut().and_then(Iterator::next).unwrap_or("");
        let r = right_lines.as_mut().and_then(Iterator::next).unwrap_or("");
        let mut row_spans = vec![Span::styled(" ".to_string(), dim_style)];
        row_spans.extend(super::plan_highlight::highlight_truncated(
            l,
            half.saturating_sub(1),
            theme,
        ));
        row_spans.push(sep.clone());
        row_spans.push(Span::styled(" ".to_string(), dim_style));
        row_spans.extend(super::plan_highlight::highlight_truncated(
            r,
            half.saturating_sub(1),
            theme,
        ));
        push_content(lines, Line::from(row_spans));
    }
    lines.skip(total_plan_lines.saturating_sub(visible_plan.end));
}

// ── Stacked layout (narrow terminals) ────────────────────────────────────────

fn build_stacked_slot_header(
    slot: Option<&CompareSlot>,
    empty_label: &str,
    theme: &ThemePalette,
) -> Vec<HeaderLine> {
    let header_style = Style::default()
        .fg(theme.semantic.text.accent)
        .add_modifier(Modifier::BOLD);
    let badge_style = Style::default().fg(theme.semantic.text.muted);
    if let Some(slot) = slot {
        vec![
            HeaderLine {
                line: Line::from(Span::styled(
                    format!(" {}", slot.source.label()),
                    header_style,
                )),
                can_flash: false,
            },
            HeaderLine {
                line: Line::from(Span::styled(slot_detail_text(Some(slot)), badge_style)),
                can_flash: false,
            },
        ]
    } else {
        vec![
            HeaderLine {
                line: Line::from(Span::styled(
                    empty_label.to_string(),
                    Style::default()
                        .fg(theme.semantic.text.dim)
                        .add_modifier(Modifier::BOLD),
                )),
                can_flash: false,
            },
            HeaderLine {
                line: Line::from(Span::styled(
                    "  Run EXPLAIN again to compare",
                    Style::default().fg(theme.semantic.text.placeholder),
                )),
                can_flash: false,
            },
        ]
    }
}

fn render_stacked_slot(
    lines: &mut VisibleLines,
    slot: Option<&CompareSlot>,
    plan_line_count: usize,
    headers: &[HeaderLine],
    theme: &ThemePalette,
) {
    push_header_lines(lines, headers);
    if let Some(slot) = slot {
        let visible_plan = lines.visible_subrange(plan_line_count);
        lines.skip(visible_plan.start);
        for line in slot
            .plan
            .raw_text
            .lines()
            .skip(visible_plan.start)
            .take(visible_plan.end - visible_plan.start)
        {
            push_content(
                lines,
                super::plan_highlight::highlight_plan_line(line, theme),
            );
        }
        lines.skip(plan_line_count.saturating_sub(visible_plan.end));
    }
}

fn render_slot_stacked(
    lines: &mut VisibleLines,
    left: Option<&CompareSlot>,
    right: Option<&CompareSlot>,
    layout: &CompareLineLayout,
    theme: &ThemePalette,
) {
    render_stacked_slot(
        lines,
        left,
        layout.left_plan,
        &layout.left_slot_headers,
        theme,
    );
    push_empty(lines);
    render_stacked_slot(
        lines,
        right,
        layout.right_plan,
        &layout.right_slot_headers,
        theme,
    );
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

    fn slot_with_plan(
        label: SlotSource,
        database_type: DatabaseType,
        line_count: usize,
    ) -> CompareSlot {
        let mut slot = sample_slot(label.clone(), "");
        slot.database_type = database_type;
        slot.plan.raw_text = (0..line_count)
            .map(|i| {
                format!(
                    "  -> Index Scan using users_{i:02}_idx on users  (cost=0.10..{}.00 rows=1 width=48)",
                    i + 10
                )
            })
            .chain(std::iter::once(
                "        Filter: (description = 'a long value that wraps in the stacked layout')"
                    .to_string(),
            ))
            .collect::<Vec<_>>()
            .join("\n");
        slot.plan.total_cost = Some(if label == SlotSource::AutoPrevious {
            100.0
        } else {
            50.0
        });
        slot.plan.top_node_type = Some(if label == SlotSource::AutoPrevious {
            "Seq Scan".to_string()
        } else {
            "Index Scan".to_string()
        });
        if database_type == DatabaseType::MySQL {
            slot.plan.is_analyze = true;
            slot.plan.actual_start_ms = Some(0.01);
            slot.plan.actual_end_ms = Some(0.5);
            slot.plan.actual_rows = Some(95.0);
            slot.plan.loops = Some(2);
        }
        slot
    }

    fn render_buffer(
        lines: Vec<Line<'static>>,
        flash_mask: Vec<bool>,
        width: u16,
        height: u16,
    ) -> ratatui::buffer::Buffer {
        use ratatui::{Terminal, backend::TestBackend};

        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                let mut lines = lines;
                apply_yank_flash_masked(&mut lines, true, &flash_mask, &DEFAULT_THEME);
                frame.render_widget(
                    Paragraph::new(lines)
                        .style(Style::default().fg(DEFAULT_THEME.semantic.text.primary))
                        .wrap(Wrap { trim: false }),
                    frame.area(),
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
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

        let layout = build_compare_line_layout(Some(&left), Some(&right), 50, &DEFAULT_THEME);
        let mut lines = VisibleLines::new(0..usize::MAX);
        render_slot_stacked(
            &mut lines,
            Some(&left),
            Some(&right),
            &layout,
            &DEFAULT_THEME,
        );
        let (lines, flash_mask) = lines.into_parts();

        let rendered: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();

        assert_eq!(lines.len(), flash_mask.len());
        assert_eq!(
            flash_mask,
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
    fn stacked_compare_empty_slot_never_marks_flashable_rows() {
        let layout = build_compare_line_layout(None, None, 50, &DEFAULT_THEME);
        let mut lines = VisibleLines::new(0..usize::MAX);
        render_slot_stacked(&mut lines, None, None, &layout, &DEFAULT_THEME);
        let (lines, flash_mask) = lines.into_parts();

        assert_eq!(lines.len(), flash_mask.len());
        assert!(flash_mask.iter().all(|&flash| !flash));
    }

    #[test]
    fn windowed_compare_lines_match_full_render_at_scroll_boundaries() {
        let postgres_left = slot_with_plan(SlotSource::AutoPrevious, DatabaseType::PostgreSQL, 15);
        let postgres_right = slot_with_plan(SlotSource::AutoLatest, DatabaseType::PostgreSQL, 10);
        let mysql_left = slot_with_plan(SlotSource::AutoPrevious, DatabaseType::MySQL, 15);
        let mysql_right = slot_with_plan(SlotSource::AutoLatest, DatabaseType::MySQL, 10);
        let cases = [
            (165, None, None),
            (165, None, Some(postgres_right.clone())),
            (165, Some(postgres_left.clone()), None),
            (
                165,
                Some(postgres_left.clone()),
                Some(postgres_right.clone()),
            ),
            (50, None, Some(mysql_right.clone())),
            (50, Some(mysql_left.clone()), Some(mysql_right.clone())),
        ];

        for (width, left, right) in cases {
            let height = 8;
            let layout =
                build_compare_line_layout(left.as_ref(), right.as_ref(), width, &DEFAULT_THEME);
            let full = build_visible_lines(
                left.as_ref(),
                right.as_ref(),
                0..usize::MAX,
                &layout,
                &DEFAULT_THEME,
            );
            assert_eq!(full.position, layout.total, "width={width}");
            let (full_lines, full_mask) = full.into_parts();
            let max_scroll = layout.total.saturating_sub(usize::from(height));

            for requested_scroll in [0, layout.total / 2, max_scroll, max_scroll + 3] {
                let visible_range =
                    visible_line_range(requested_scroll, layout.total, usize::from(height));
                let optimized = build_visible_lines(
                    left.as_ref(),
                    right.as_ref(),
                    visible_range.clone(),
                    &layout,
                    &DEFAULT_THEME,
                );
                assert_eq!(optimized.position, layout.total, "width={width}");
                let (optimized_lines, optimized_mask) = optimized.into_parts();
                let expected_start = requested_scroll.min(max_scroll);
                let expected_lines = full_lines.iter().skip(expected_start).cloned().collect();
                let expected_mask = full_mask.iter().skip(expected_start).copied().collect();

                assert_eq!(
                    render_buffer(optimized_lines, optimized_mask, width, height),
                    render_buffer(expected_lines, expected_mask, width, height),
                    "width={width} scroll={requested_scroll} visible={visible_range:?} total={}",
                    layout.total,
                );
            }
        }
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
