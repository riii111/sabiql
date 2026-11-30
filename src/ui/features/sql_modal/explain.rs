use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::model::app_state::AppState;
use crate::app::model::explain_context::ExplainLineLayout;
use crate::app::model::shared::flash_timer::FlashId;
use crate::app::model::shared::render_output::ExplainViewport;
use crate::app::model::shared::text_input::TextInputState;
use crate::app::model::sql_editor::modal::{HIGH_RISK_INPUT_VISIBLE_WIDTH, SqlModalStatus};
use crate::app::policy::write::sql_risk::AcknowledgeReason;
use crate::app::policy::{FeaturePolicy, FeatureRequirement};
use crate::app::update::input::keymap::{HintSurface, KeyContext, sql_view_hints};
use crate::domain::DatabaseType;
use crate::domain::explain_plan::ExplainPlan;
use crate::domain::sqlite_sql::SQLITE_EXPLAIN_QUERY_PLAN_PREFIX;
use crate::primitives::atoms::{apply_yank_flash, text_cursor_spans};
use crate::theme::ThemePalette;

use super::scroll::{measure_line, render_lines};

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    now: Instant,
    theme: &ThemePalette,
) -> Option<ExplainViewport> {
    let feature_policy = FeaturePolicy::new(&state.session.active_engine_feature_profile());
    if !feature_policy.is_enabled(FeatureRequirement::Explain) {
        let placeholder = Line::from(Span::styled(
            " EXPLAIN is unavailable for this database",
            Style::default().fg(theme.semantic.text.placeholder),
        ));
        frame.render_widget(Paragraph::new(vec![placeholder]), area);
        return None;
    }

    // Inline EXPLAIN ANALYZE confirmation for destructive DML
    if let SqlModalStatus::ConfirmingAnalyzeHigh {
        query,
        input,
        target_name,
    } = state.sql_modal.status()
    {
        let lines = build_analyze_confirm_lines(area, query, input, target_name, theme);
        render_scrolled(frame, area, lines, state.explain.confirm_scroll_offset());
        return None;
    }

    if let SqlModalStatus::ConfirmingAnalyzeRisk { query, reason } = state.sql_modal.status() {
        let lines = build_analyze_acknowledge_lines(area, query, reason, theme);
        render_scrolled(frame, area, lines, state.explain.confirm_scroll_offset());
        return None;
    }

    if let Some(error) = state.explain.error() {
        Some(render_body(frame, area, state, error, None, |line| {
            Line::styled(line, Style::default().fg(theme.semantic.status.error))
        }))
    } else if let Some(plan_text) = state.explain.plan_text() {
        let (label, label_style) = if state.explain.is_analyze() {
            (
                "EXPLAIN ANALYZE",
                Style::default()
                    .fg(theme.semantic.text.accent)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            match state.session.active_database_type_or_default() {
                DatabaseType::SQLite => (
                    SQLITE_EXPLAIN_QUERY_PLAN_PREFIX,
                    Style::default()
                        .fg(theme.semantic.text.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                DatabaseType::PostgreSQL | DatabaseType::MySQL => (
                    "EXPLAIN",
                    Style::default()
                        .fg(theme.semantic.text.accent)
                        .add_modifier(Modifier::BOLD),
                ),
            }
        };
        let time_secs = state.explain.execution_time_ms() as f64 / 1000.0;
        let header = Line::from(vec![
            Span::styled(format!("{label} "), label_style),
            Span::styled(
                format!("({time_secs:.2}s)"),
                Style::default().fg(theme.semantic.text.muted),
            ),
        ]);

        let query_snippet = state.explain.plan_query_snippet().unwrap_or("");
        let query_line = Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                query_snippet,
                Style::default().fg(theme.semantic.text.muted),
            ),
        ]);

        let mut lines = vec![header, query_line];
        let shows_actual_metrics = match state.session.active_database_type_or_default() {
            DatabaseType::MySQL => state.explain.is_analyze(),
            DatabaseType::PostgreSQL | DatabaseType::SQLite => false,
        };
        if shows_actual_metrics {
            lines.push(Line::from(Span::styled(
                format!("  {}", format_actual_metrics(state.explain.current_plan())),
                Style::default().fg(theme.semantic.text.muted),
            )));
        }
        lines.push(Line::raw(""));
        let header = Paragraph::new(lines).wrap(Wrap { trim: false });
        let max_header_height = area.height.saturating_sub(u16::from(!plan_text.is_empty()));
        let header_height = header
            .line_count(area.width)
            .min(usize::from(max_header_height)) as u16;
        let [header_area, body] =
            Layout::vertical([Constraint::Length(header_height), Constraint::Min(0)]).areas(area);
        frame.render_widget(header, header_area);

        let flash = state
            .flash_timers
            .is_active(FlashId::SqlModal, now)
            .then_some(theme);
        Some(render_body(frame, body, state, plan_text, flash, |line| {
            super::plan_highlight::highlight_plan_line(line, theme)
        }))
    } else {
        let explain_key = sql_view_hints(
            HintSurface::ExplainPlaceholder,
            &KeyContext::from_state(state),
        )
        .into_iter()
        .next()
        .map_or_else(String::new, |hint| hint.key);
        let placeholder = Line::from(Span::styled(
            format!(" Press {explain_key} to run EXPLAIN"),
            Style::default().fg(theme.semantic.text.placeholder),
        ));
        frame.render_widget(Paragraph::new(vec![placeholder]), area);
        None
    }
}

fn render_body<'a>(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    text: &'a str,
    flash: Option<&ThemePalette>,
    build_line: impl Fn(&'a str) -> Line<'a>,
) -> ExplainViewport {
    let layout = state
        .explain
        .plan_line_layout(area.width)
        .cloned()
        .unwrap_or_else(|| {
            let heights = text.lines().map(|line| {
                // Neither highlighting nor Ratatui's display cells can exceed the raw byte length.
                if area.width > 0 && line.len() <= usize::from(area.width) {
                    1
                } else {
                    measure_line(build_line(line), area.width)
                }
            });
            ExplainLineLayout::new(area.width, heights)
        });
    let max_scroll = layout.max_scroll(area.height);
    let offset = state.explain.scroll_offset().min(max_scroll);
    let (start, wrapped_offset) = layout.position(offset);
    let mut lines: Vec<_> = text
        .lines()
        .skip(start)
        .take(usize::from(area.height))
        .map(build_line)
        .collect();
    if let Some(theme) = flash {
        apply_yank_flash(&mut lines, true, theme);
    }
    render_lines(frame, area, lines, wrapped_offset);
    ExplainViewport { layout, max_scroll }
}

pub(super) fn format_actual_metrics(plan: Option<&ExplainPlan>) -> String {
    let Some(plan) = plan else {
        return "Actual: unavailable".to_string();
    };
    let (Some(start), Some(end), Some(rows), Some(loops)) = (
        plan.actual_start_ms,
        plan.actual_end_ms,
        plan.actual_rows,
        plan.loops,
    ) else {
        return "Actual: unavailable".to_string();
    };

    format!("Actual: time={start:.3}..{end:.3} ms rows={rows} loops={loops}")
}

fn render_scrolled(frame: &mut Frame, area: Rect, lines: Vec<Line>, scroll_offset: usize) {
    let max_scroll = lines.len().saturating_sub(area.height as usize);
    let clamped = scroll_offset.min(max_scroll);
    let visible: Vec<Line> = lines.into_iter().skip(clamped).collect();
    frame.render_widget(Paragraph::new(visible).wrap(Wrap { trim: false }), area);
}

fn build_analyze_confirm_lines<'a>(
    area: Rect,
    query: &'a str,
    input: &'a TextInputState,
    name: &'a str,
    theme: &ThemePalette,
) -> Vec<Line<'a>> {
    let mut lines = Vec::new();

    let header_style = Style::default()
        .fg(theme.semantic.status.error)
        .add_modifier(Modifier::BOLD);

    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        " \u{26a0} EXPLAIN ANALYZE",
        header_style,
    )));
    lines.push(Line::raw(""));

    let sep = "\u{2500}".repeat(area.width.saturating_sub(2) as usize);
    lines.push(Line::styled(format!(" {sep}"), theme.modal_border_style()));
    lines.push(Line::raw(""));

    lines.push(Line::from(Span::styled(
        " This is a destructive statement. EXPLAIN ANALYZE will",
        header_style,
    )));
    lines.push(Line::from(Span::styled(
        " execute it and data loss may occur.",
        header_style,
    )));
    lines.push(Line::raw(""));

    let full_query = query;
    for line in full_query.lines() {
        lines.push(Line::from(Span::styled(
            format!("  {line}"),
            Style::default().fg(theme.semantic.text.dim),
        )));
    }
    lines.push(Line::raw(""));

    let is_match = input.content() == name;
    let prompt = format!(" Type \"{name}\" to confirm: > ");
    let mut prompt_spans = vec![Span::styled(
        prompt,
        Style::default().fg(theme.semantic.text.secondary),
    )];
    prompt_spans.extend(text_cursor_spans(
        input.content(),
        input.cursor(),
        input.viewport_offset(),
        HIGH_RISK_INPUT_VISIBLE_WIDTH,
        theme,
    ));
    if is_match {
        prompt_spans.push(Span::styled(
            " \u{2713}",
            Style::default().fg(theme.semantic.status.success),
        ));
    }
    lines.push(Line::from(prompt_spans));

    lines
}

fn build_analyze_acknowledge_lines<'a>(
    area: Rect,
    query: &'a str,
    reason: &AcknowledgeReason,
    theme: &ThemePalette,
) -> Vec<Line<'a>> {
    let mut lines = Vec::new();

    let (header_color, explanation) = match reason {
        AcknowledgeReason::UnknownRisk => (
            theme.semantic.status.warning,
            [
                " sabiql can't assess this statement's risk.",
                " EXPLAIN ANALYZE will execute it.",
            ],
        ),
        AcknowledgeReason::TargetNameUnavailable => (
            theme.semantic.status.error,
            [
                " This is a destructive statement. EXPLAIN ANALYZE will",
                " execute it and data loss may occur.",
            ],
        ),
        AcknowledgeReason::NonAtomicTransaction => (
            theme.semantic.status.warning,
            [
                " SQLite must run this script without an automatic",
                " transaction. EXPLAIN ANALYZE will execute it.",
            ],
        ),
        AcknowledgeReason::AnalyzeExecution => (
            theme.semantic.status.warning,
            [
                " This read-only statement will be executed.",
                " EXPLAIN ANALYZE will run it and may take time.",
            ],
        ),
    };
    let header_style = Style::default()
        .fg(header_color)
        .add_modifier(Modifier::BOLD);

    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        " \u{26a0} EXPLAIN ANALYZE",
        header_style,
    )));
    lines.push(Line::raw(""));

    let sep = "\u{2500}".repeat(area.width.saturating_sub(2) as usize);
    lines.push(Line::styled(format!(" {sep}"), theme.modal_border_style()));
    lines.push(Line::raw(""));

    for text in explanation {
        lines.push(Line::from(Span::styled(text, header_style)));
    }
    if matches!(reason, AcknowledgeReason::AnalyzeExecution) {
        lines.push(Line::from(Span::styled(
            " Risk: LOW",
            Style::default().fg(theme.semantic.text.secondary),
        )));
    }
    lines.push(Line::raw(""));

    for line in query.lines() {
        lines.push(Line::from(Span::styled(
            format!("  {line}"),
            Style::default().fg(theme.semantic.text.dim),
        )));
    }
    lines
}
