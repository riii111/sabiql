use crate::primitives::atoms::render_empty_state;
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
use crate::app::model::sql_editor::modal::SqlModalStatus;
use crate::app::policy::write::sql_risk::ConfirmationReason;
use crate::app::policy::{FeaturePolicy, FeatureRequirement};
use crate::app::update::input::keymap::{HintSurface, KeyContext, sql_view_hints};
use crate::domain::DatabaseType;
use crate::domain::explain_plan::ExplainPlan;
use crate::domain::sqlite_sql::SQLITE_EXPLAIN_QUERY_PLAN_PREFIX;
use crate::primitives::atoms::apply_yank_flash;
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
        render_empty_state(
            frame,
            area,
            "EXPLAIN is unavailable for this database",
            Style::default().fg(theme.semantic.text.placeholder),
        );
        return None;
    }

    if let SqlModalStatus::ConfirmingAnalyze(confirmation) = state.sql_modal.status() {
        let lines = build_analyze_acknowledge_lines(
            area,
            &confirmation.query,
            state.sql_modal.confirmation_reason(),
            theme,
        );
        return Some(super::scroll::render_confirmation(
            frame,
            area,
            lines,
            state.explain.confirm_scroll_offset(),
        ));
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
        render_empty_state(
            frame,
            area,
            &format!("Press {explain_key} to run EXPLAIN"),
            Style::default().fg(theme.semantic.text.placeholder),
        );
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

fn build_analyze_acknowledge_lines<'a>(
    area: Rect,
    query: &'a str,
    reason: ConfirmationReason,
    theme: &ThemePalette,
) -> Vec<Line<'a>> {
    let mut lines = Vec::new();

    let header_style = Style::default()
        .fg(theme.semantic.status.warning)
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

    for message in super::confirmation::messages(reason, true) {
        lines.push(Line::from(Span::styled(
            format!(" {message}"),
            header_style,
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
