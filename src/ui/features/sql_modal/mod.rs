mod compare;
mod explain;
mod plan_highlight;

use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::model::app_state::AppState;
use crate::app::model::shared::engine_feature_profile::EngineFeatureProfile;
use crate::app::model::shared::render_output::{ExplainLayout, ModalTab, PaneArea};
use crate::app::model::sql_editor::modal::{SQL_MODAL_HEIGHT_PERCENT, SqlModalStatus, SqlModalTab};
use crate::app::policy::write::sql_risk::AcknowledgeReason;
use crate::app::update::input::keymap::{
    HintSurface, KeyContext, sql_confirmation_hints, sql_edit_hints, sql_view_hints,
};
use crate::primitives::molecules::overlay::{centered_rect, render_scrim};
use crate::primitives::molecules::{
    FooterHintBar, push_modal_tab, render_modal_with_border_color, tab_span,
};
use crate::theme::ThemePalette;

mod completion;
mod editor;
mod scroll;
mod status;

pub(crate) struct SqlModal;

impl SqlModal {
    pub(crate) fn render(
        frame: &mut Frame,
        state: &AppState,
        now: Instant,
        theme: &ThemePalette,
        hits: &mut Vec<(ModalTab, PaneArea)>,
    ) -> Option<ExplainLayout> {
        let is_confirming = matches!(
            state.sql_modal.status(),
            SqlModalStatus::ConfirmingHigh { .. } | SqlModalStatus::ConfirmingRisk { .. }
        );
        let engine_feature_profile = state.session.active_engine_feature_profile();
        let active_tab =
            engine_feature_profile.normalize_sql_modal_tab(state.sql_modal.active_tab());
        let confirmation_hints =
            sql_confirmation_hints(HintSurface::Border, &KeyContext::from_state(state));

        let (_, inner) = if is_confirming {
            match state.sql_modal.status() {
                SqlModalStatus::ConfirmingHigh { decision, .. } => {
                    let title = format!(
                        " SQL \u{2500}\u{2500} \u{26a0} {} ",
                        decision.risk_level.as_str()
                    );
                    let footer = FooterHintBar::new(
                        confirmation_hints
                            .iter()
                            .map(|hint| (hint.key.clone(), hint.short)),
                    );
                    render_modal_with_border_color(
                        frame,
                        Constraint::Percentage(80),
                        Constraint::Percentage(SQL_MODAL_HEIGHT_PERCENT),
                        &title,
                        footer,
                        theme.semantic.status.error,
                        theme,
                    )
                }
                SqlModalStatus::ConfirmingRisk { reason, .. } => {
                    let (title, border_color) = match reason {
                        AcknowledgeReason::UnknownRisk => (
                            " SQL \u{2500}\u{2500} \u{26a0} UNKNOWN RISK ",
                            theme.semantic.status.warning,
                        ),
                        AcknowledgeReason::TargetNameUnavailable => (
                            " SQL \u{2500}\u{2500} \u{26a0} HIGH ",
                            theme.semantic.status.error,
                        ),
                        AcknowledgeReason::NonAtomicTransaction => (
                            " SQL \u{2500}\u{2500} \u{26a0} NON-ATOMIC ",
                            theme.semantic.status.warning,
                        ),
                        AcknowledgeReason::AnalyzeExecution => (
                            " SQL \u{2500}\u{2500} \u{26a0} LOW RISK ",
                            theme.semantic.status.warning,
                        ),
                    };
                    render_modal_with_border_color(
                        frame,
                        Constraint::Percentage(80),
                        Constraint::Percentage(SQL_MODAL_HEIGHT_PERCENT),
                        title,
                        FooterHintBar::new(confirmation_hints.iter()),
                        border_color,
                        theme,
                    )
                }
                _ => unreachable!(),
            }
        } else {
            let hint = match state.sql_modal.status() {
                SqlModalStatus::Editing => FooterHintBar::new(sql_edit_hints(
                    HintSurface::Border,
                    &KeyContext::from_state(state),
                )),
                SqlModalStatus::Running => FooterHintBar::message("Running\u{2026}"),
                SqlModalStatus::ConfirmingAnalyzeHigh { .. }
                | SqlModalStatus::ConfirmingAnalyzeRisk { .. } => {
                    FooterHintBar::new(confirmation_hints.iter())
                }
                _ => FooterHintBar::new(sql_view_hints(
                    HintSurface::Border,
                    &KeyContext::from_state(state),
                )),
            };
            Self::render_modal_with_tabs(
                frame,
                active_tab,
                hint,
                &engine_feature_profile,
                theme,
                hits,
            )
        };

        // Add 1-char horizontal padding for breathing room inside the modal
        let content_area = Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(2),
            ..inner
        };

        let status_height = if matches!(
            state.sql_modal.status(),
            SqlModalStatus::ConfirmingHigh { .. } | SqlModalStatus::ConfirmingRisk { .. }
        ) {
            3
        } else {
            status::status_height(state, content_area.width)
        };

        let [main_area, separator_area, status_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(status_height),
        ])
        .areas(content_area);

        // Draw horizontal separator between editor and status bar
        let sep_line = "\u{2500}".repeat(separator_area.width as usize);
        frame.render_widget(
            Paragraph::new(Line::styled(sep_line, theme.modal_border_style())),
            separator_area,
        );

        if is_confirming || active_tab == SqlModalTab::Sql {
            editor::render_editor(frame, main_area, state, now, theme);
            status::render_status(frame, status_area, state, theme);

            if matches!(state.sql_modal.status(), SqlModalStatus::Editing)
                && state.sql_modal.completion().visible
                && !state.sql_modal.completion().candidates.is_empty()
            {
                completion::render_completion_popup(frame, inner, main_area, state, theme);
            }
        } else if active_tab == SqlModalTab::Plan {
            let viewport = explain::render(frame, main_area, state, now, theme);
            status::render_status(frame, status_area, state, theme);
            return viewport.map(ExplainLayout::Plan);
        } else {
            let viewport = compare::render(frame, main_area, state, now, theme);
            status::render_status(frame, status_area, state, theme);
            return Some(ExplainLayout::Compare(viewport));
        }

        None
    }

    fn render_modal_with_tabs(
        frame: &mut Frame,
        active_tab: SqlModalTab,
        hint: FooterHintBar,
        engine_feature_profile: &EngineFeatureProfile,
        theme: &ThemePalette,
        hits: &mut Vec<(ModalTab, PaneArea)>,
    ) -> (Rect, Rect) {
        let area = centered_rect(
            frame.area(),
            Constraint::Percentage(80),
            Constraint::Percentage(SQL_MODAL_HEIGHT_PERCENT),
        );
        render_scrim(frame, theme);
        frame.render_widget(Clear, area);

        let title_area = Rect::new(
            area.x.saturating_add(1),
            area.y,
            area.width.saturating_sub(2),
            area.height.min(1),
        );
        let title = Self::build_title_with_tabs(
            active_tab,
            engine_feature_profile,
            theme,
            title_area,
            hits,
        );
        let block = Block::default()
            .title(title)
            .title_bottom(hint.line(theme))
            .borders(Borders::ALL)
            .border_set(border::ROUNDED)
            .border_style(theme.modal_border_style())
            .style(Style::default().fg(theme.semantic.text.primary));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        (area, inner)
    }

    fn build_title_with_tabs(
        active_tab: SqlModalTab,
        engine_feature_profile: &EngineFeatureProfile,
        theme: &ThemePalette,
        area: Rect,
        hits: &mut Vec<(ModalTab, PaneArea)>,
    ) -> Line<'static> {
        let title_style = theme.modal_title_style();
        let supported_tabs = engine_feature_profile.supported_sql_modal_tabs();

        if supported_tabs.len() == 1 {
            return Line::from(vec![Span::styled(" SQL Editor ", title_style)]);
        }

        let mut line = Line::from(vec![
            Span::styled(" SQL Editor ", title_style),
            Span::styled("\u{2500}\u{2500} ", theme.modal_border_style()),
        ]);
        for tab in supported_tabs {
            let label = match tab {
                SqlModalTab::Sql => "[SQL]",
                SqlModalTab::Plan => "[Plan]",
                SqlModalTab::Compare => "[Compare]",
            };
            push_modal_tab(
                &mut line,
                area,
                hits,
                ModalTab::Sql(*tab),
                tab_span(label, *tab == active_tab, theme),
            );
            line.push_span(Span::raw(" "));
        }
        line
    }
}
