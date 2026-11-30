mod columns;

use std::collections::BTreeSet;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use self::columns::{GridColumn, visible_columns};
use crate::primitives::atoms::{panel_block_highlight, text_cursor_spans};

use crate::app::model::app_state::AppState;
use crate::app::model::shared::focused_pane::FocusedPane;
use crate::app::model::shared::input_mode::InputMode;
use crate::app::model::shared::motion::ScrolledPane;
use crate::app::model::shared::text_input::input_viewport;
use crate::app::model::shared::ui_state::{RESULT_INNER_OVERHEAD, ResultSelection, YankFlash};
use crate::app::model::shared::viewport::{
    ColumnWidthConfig, ColumnWidthsCache, MAX_COL_WIDTH, ViewportPlan, max_scroll_offset,
    widths_fingerprint,
};
use crate::domain::{QueryResult, QuerySource, QueryValue};
use crate::primitives::utils::text_utils::{
    MIN_COL_WIDTH, PADDING, calculate_header_min_widths, truncate_to_width,
};
use crate::theme::ThemePalette;

pub(crate) struct ResultPane;

struct EditingCellView<'a> {
    row: usize,
    col: usize,
    draft: &'a str,
    actively_editing: bool,
    cursor: usize,
}

struct ResultTableParams<'a> {
    scroll_offset: usize,
    column_position: f64,
    stored_plan: &'a ViewportPlan,
    stored_cache: &'a ColumnWidthsCache,
    result_generation: u64,
    selection: &'a ResultSelection,
    editing_cell: Option<EditingCellView<'a>>,
    staged_delete_rows: &'a BTreeSet<usize>,
    yank_flash: Option<YankFlash>,
    now: Instant,
}

impl ResultPane {
    pub(crate) fn render(
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        now: Instant,
        theme: &ThemePalette,
    ) -> (ViewportPlan, ColumnWidthsCache) {
        let is_focused = state.ui.focused_pane() == FocusedPane::Result;
        let should_highlight = state
            .query
            .result_highlight_until()
            .is_some_and(|t| now < t);

        let result = state.query.visible_result();
        let title = Self::build_title(result);

        let block = panel_block_highlight(&title, is_focused, should_highlight, theme);

        let default_result = || (ViewportPlan::default(), ColumnWidthsCache::default());

        if let Some(result) = result {
            if result.is_error() {
                Self::render_error(frame, area, result, block, theme);
                default_result()
            } else if result.data_row_count() == 0 {
                Self::render_empty(frame, area, block, theme);
                default_result()
            } else {
                let inner = block.inner(area);
                let visible = inner.height.saturating_sub(RESULT_INNER_OVERHEAD) as usize;
                let actual_offset = state.result_interaction.scroll_offset();
                let max_offset = max_scroll_offset(result.data_row_count(), visible);
                let scroll_offset = if visible == state.result_visible_rows() {
                    state
                        .motion
                        .scroll_offset(ScrolledPane::Result, actual_offset, now)
                } else {
                    actual_offset.min(max_offset)
                };
                let horizontal_offset = state.result_interaction.horizontal_offset();
                let column_position =
                    if inner.width == state.ui.result_viewport_plan.available_width {
                        state.motion.result_column_position(horizontal_offset, now)
                    } else {
                        horizontal_offset as f64
                    };
                let cell_edit = state.result_interaction.cell_edit();
                let editing_cell = cell_edit.is_active().then(|| EditingCellView {
                    row: cell_edit.row().unwrap_or_default(),
                    col: cell_edit.col().unwrap_or_default(),
                    draft: cell_edit.draft_value(),
                    actively_editing: state.input_mode() == InputMode::CellEdit,
                    cursor: cell_edit.input().cursor(),
                });
                Self::render_table(
                    frame,
                    area,
                    result,
                    block,
                    ResultTableParams {
                        scroll_offset,
                        column_position,
                        stored_plan: &state.ui.result_viewport_plan,
                        stored_cache: &state.ui.result_widths_cache,
                        result_generation: state.query.result_generation(),
                        selection: state.result_interaction.selection(),
                        editing_cell,
                        staged_delete_rows: state.result_interaction.staged_delete_rows(),
                        yank_flash: state.flash_timers.result(),
                        now,
                    },
                    theme,
                )
            }
        } else {
            Self::render_placeholder(frame, area, block, theme);
            default_result()
        }
    }

    fn build_title(result: Option<&QueryResult>) -> String {
        match result {
            None => " [3] Result ".to_string(),
            Some(r) => {
                let name = match r.source {
                    QuerySource::Preview => "Result",
                    QuerySource::Adhoc => "Result Query",
                };

                if r.is_error() {
                    format!(" [3] {name} ERROR ")
                } else {
                    format!(
                        " [3] {} ({}, {}ms) ",
                        name,
                        format_row_count(r.row_count()),
                        r.execution_time_ms,
                    )
                }
            }
        }
    }

    fn render_placeholder(frame: &mut Frame, area: Rect, block: Block, theme: &ThemePalette) {
        let content = Paragraph::new("(select a table to preview)")
            .block(block)
            .style(Style::default().fg(theme.semantic.text.placeholder));
        frame.render_widget(content, area);
    }

    fn render_empty(frame: &mut Frame, area: Rect, block: Block, theme: &ThemePalette) {
        let content = Paragraph::new("No rows returned")
            .block(block)
            .style(Style::default().fg(theme.semantic.text.placeholder));
        frame.render_widget(content, area);
    }

    fn render_error(
        frame: &mut Frame,
        area: Rect,
        result: &QueryResult,
        block: Block,
        theme: &ThemePalette,
    ) {
        let error_msg = result.error.as_deref().unwrap_or("Unknown error");

        let block = block.style(Style::default().fg(theme.semantic.status.error));

        let content = Paragraph::new(error_msg)
            .block(block)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(theme.semantic.status.error));

        frame.render_widget(content, area);
    }

    fn render_table(
        frame: &mut Frame,
        area: Rect,
        result: &QueryResult,
        block: Block,
        params: ResultTableParams,
        theme: &ThemePalette,
    ) -> (ViewportPlan, ColumnWidthsCache) {
        let ResultTableParams {
            scroll_offset,
            column_position,
            stored_plan,
            stored_cache,
            result_generation,
            selection,
            editing_cell,
            staged_delete_rows,
            yank_flash,
            now,
        } = params;
        let inner = block.inner(area);
        frame.render_widget(block, area);

        if result.columns.is_empty() {
            return (ViewportPlan::default(), ColumnWidthsCache::default());
        }

        let cached = stored_cache.is_valid(result_generation);
        let fresh_ideal;
        let fresh_min;
        let (ideal_widths, min_widths) = if cached {
            (
                &stored_cache.ideal_widths[..],
                &stored_cache.header_min_widths[..],
            )
        } else {
            fresh_ideal = calculate_result_ideal_widths(result);
            fresh_min = calculate_header_min_widths(&result.columns);
            (&fresh_ideal[..], &fresh_min[..])
        };

        let fingerprint = widths_fingerprint(ideal_widths, min_widths);
        let plan = if stored_plan.needs_recalculation(inner.width, fingerprint) {
            ViewportPlan::calculate(ideal_widths, min_widths, inner.width)
        } else {
            stored_plan.clone()
        };

        let widths_cache = if cached {
            stored_cache.clone()
        } else {
            ColumnWidthsCache::new(
                ideal_widths.to_vec(),
                min_widths.to_vec(),
                result_generation,
            )
        };

        let column_position = column_position.min(plan.max_offset as f64);

        let config = ColumnWidthConfig {
            ideal_widths,
            min_widths,
        };
        let columns = visible_columns(&config, &plan, column_position);
        if columns.is_empty() {
            return (plan, widths_cache);
        }

        let widths: Vec<Constraint> = columns
            .iter()
            .map(|col| Constraint::Length(col.width))
            .collect();

        let header = Row::new(columns.iter().map(|col| {
            let col_name = result.columns.get(col.index).map_or("", String::as_str);
            col.cell(col_name)
        }))
        .style(
            Style::default()
                .add_modifier(Modifier::UNDERLINED)
                .add_modifier(Modifier::BOLD)
                .fg(theme.semantic.text.primary),
        )
        .height(1);

        let data_rows_visible = inner.height.saturating_sub(RESULT_INNER_OVERHEAD) as usize;
        let scroll_offset = scroll_offset.min(max_scroll_offset(
            result.data_row_count(),
            data_rows_visible,
        ));
        let scroll_viewport_size = data_rows_visible;
        let active_row = selection.row();
        let active_cell = selection.cell();

        let yank_flash_active = yank_flash.is_some_and(|f| now < f.until);

        let rows: Vec<Row> = (scroll_offset..result.data_row_count())
            .take(data_rows_visible)
            .map(|abs_row_idx| {
                let is_staged_for_delete = staged_delete_rows.contains(&abs_row_idx);
                let is_active_row = active_row == Some(abs_row_idx);
                // None = no flash; Some(None) = full row; Some(Some(c)) = cell c
                let flash_scope = yank_flash
                    .filter(|f| yank_flash_active && f.row == abs_row_idx)
                    .map(|f| f.col);
                let is_row_flash = flash_scope == Some(None);
                let row_bg = if is_row_flash {
                    Some(theme.component.feedback.yank_flash_bg)
                } else if is_staged_for_delete {
                    Some(theme.component.table.staged_delete_bg)
                } else if is_active_row {
                    Some(theme.component.table.result_row_active_bg)
                } else if (abs_row_idx - scroll_offset) % 2 == 1 {
                    Some(theme.component.table.striped_row_bg)
                } else {
                    None
                };

                let cells: Vec<Cell> = columns
                    .iter()
                    .map(|&column| {
                        let is_editing_cell = editing_cell
                            .as_ref()
                            .is_some_and(|e| e.row == abs_row_idx && e.col == column.index);
                        let mut cell;
                        if let Some(e) = &editing_cell
                            && is_editing_cell
                        {
                            if e.actively_editing {
                                let line = cell_edit_line_with_cursor(
                                    e.draft,
                                    e.cursor,
                                    usize::from(column.width),
                                    theme,
                                );
                                cell = Cell::from(line).style(
                                    Style::default()
                                        .bg(theme.component.table.result_cell_active_bg)
                                        .fg(theme.component.table.cell_edit_fg),
                                );
                            } else {
                                let display = truncate_cell(e.draft, usize::from(column.width));
                                cell = Cell::from(display).style(
                                    Style::default()
                                        .bg(theme.component.table.result_cell_active_bg)
                                        .fg(theme.semantic.status.pending),
                                );
                            }
                        } else {
                            cell = result_cell(result, abs_row_idx, column, theme);
                        }
                        if !is_editing_cell {
                            if is_row_flash || flash_scope == Some(Some(column.index)) {
                                cell = cell
                                    .fg(theme.component.feedback.yank_flash_fg)
                                    .bg(theme.component.feedback.yank_flash_bg);
                            } else if is_staged_for_delete {
                                cell = cell.fg(theme.component.table.staged_delete_fg);
                            } else if is_active_row && active_cell == Some(column.index) {
                                cell = cell.bg(theme.component.table.result_cell_active_bg);
                            }
                        }
                        cell
                    })
                    .collect();

                let mut r = Row::new(cells);
                if let Some(bg) = row_bg {
                    r = r.style(Style::default().bg(bg));
                }
                r
            })
            .collect();

        let table = Table::new(rows, widths)
            .header(header)
            .style(Style::default().fg(theme.semantic.text.primary));

        frame.render_widget(table, inner);

        // Scroll indicators (pass inner area, not outer with border)
        let total_rows = result.data_row_count();
        let total_cols = result.column_count();

        use crate::primitives::atoms::scroll_indicator::{
            HorizontalScrollParams, VerticalScrollParams, render_horizontal_scroll_indicator,
            render_vertical_scroll_indicator_bar,
        };
        let has_h_scroll = plan.has_horizontal_scroll();
        render_vertical_scroll_indicator_bar(
            frame,
            inner,
            VerticalScrollParams {
                position: scroll_offset,
                viewport_size: scroll_viewport_size,
                total_items: total_rows,
                has_horizontal_scrollbar: has_h_scroll,
            },
            theme,
        );
        render_horizontal_scroll_indicator(
            frame,
            inner,
            HorizontalScrollParams {
                position: column_position,
                viewport_size: plan.indicator_viewport_size(),
                total_items: total_cols,
                label: "col",
            },
            theme,
        );

        (plan, widths_cache)
    }
}

fn calculate_result_ideal_widths(result: &QueryResult) -> Vec<u16> {
    calculate_ideal_widths_with(
        &result.columns,
        result.data_row_count(),
        |row_idx, col_idx| display_width_at(result, row_idx, col_idx),
    )
}

const BLOB_PREVIEW_BYTES: usize = 8;

fn format_row_count(row_count: usize) -> String {
    if row_count == 1 {
        "1 row".to_string()
    } else {
        format!("{row_count} rows")
    }
}

const NULL_LABEL: &str = "(null)";
const EMPTY_LABEL: &str = "(empty)";

fn result_cell(
    result: &QueryResult,
    row: usize,
    column: GridColumn,
    theme: &ThemePalette,
) -> Cell<'static> {
    if !result.has_typed_values() {
        let text = result.display_value_ref_at(row, column.index).map(|value| {
            truncate_display_text(value.as_ref(), false, usize::from(column.content_width))
        });
        return column.cell(text.unwrap_or_default());
    }
    let Some(value) = result.value_at(row, column.index) else {
        return Cell::default();
    };
    query_value_cell(value, column, theme)
}

fn query_value_cell(value: &QueryValue, column: GridColumn, theme: &ThemePalette) -> Cell<'static> {
    let max_width = usize::from(column.content_width);
    let placeholder = |label: &'static str, compact| {
        let text = if label.width() <= max_width {
            label
        } else {
            compact
        };
        column.cell(text).fg(theme.semantic.text.secondary).italic()
    };
    match value {
        QueryValue::Null => placeholder(NULL_LABEL, "∅"),
        QueryValue::Text(text) if text.is_empty() => placeholder(EMPTY_LABEL, "''"),
        QueryValue::Text(value) | QueryValue::SqlLiteral(value) => {
            column.cell(truncate_display_text(value, true, max_width))
        }
        QueryValue::Blob(_) => column.cell(blob_display_value_at_width(value, max_width)),
    }
}

fn display_width_at(result: &QueryResult, row: usize, col: usize) -> Option<usize> {
    if result.has_typed_values() {
        result.value_at(row, col).map(query_value_display_width)
    } else {
        result
            .display_value_ref_at(row, col)
            .map(|value| display_width_of_first_line(value.as_ref(), false))
    }
}

fn query_value_display_width(value: &QueryValue) -> usize {
    match value {
        QueryValue::Null => UnicodeWidthStr::width(NULL_LABEL),
        QueryValue::Text(text) if text.is_empty() => UnicodeWidthStr::width(EMPTY_LABEL),
        QueryValue::Text(value) | QueryValue::SqlLiteral(value) => {
            display_width_of_first_line(value, true)
        }
        QueryValue::Blob(bytes) => blob_display_width(bytes),
    }
}

fn display_width_of_first_line(value: &str, escape_nul: bool) -> usize {
    let first_line = value.split('\n').next().unwrap_or(value);
    if escape_nul {
        first_line
            .split('\0')
            .map(UnicodeWidthStr::width)
            .sum::<usize>()
            + first_line.matches('\0').count() * 2
    } else {
        UnicodeWidthStr::width(first_line)
    }
}

fn display_grapheme_info(value: &str, escape_nul: bool) -> (&str, usize) {
    if escape_nul && value == "\0" {
        ("\\0", 2)
    } else {
        (value, UnicodeWidthStr::width(value))
    }
}

fn truncate_display_text(value: &str, escape_nul: bool, max_width: usize) -> String {
    let budget = max_width.saturating_sub(3);
    let mut display = String::new();
    let mut display_width = 0usize;

    for (offset, grapheme) in value.grapheme_indices(true) {
        // LF ends the first line. In the CRLF grapheme, CR still belongs to it.
        let line_ending = grapheme.strip_suffix('\n');
        let (display_grapheme, width) =
            display_grapheme_info(line_ending.unwrap_or(grapheme), escape_nul);
        if display_width.saturating_add(width) > max_width {
            if max_width < 3 {
                return ".".repeat(max_width);
            }
            display.clear();
            let mut truncated_width = 0usize;
            for grapheme in value[..offset].graphemes(true) {
                let (display_grapheme, width) = display_grapheme_info(grapheme, escape_nul);
                if truncated_width.saturating_add(width) <= budget {
                    display.push_str(display_grapheme);
                    truncated_width += width;
                }
            }
            display.push_str("...");
            return display;
        }

        display.push_str(display_grapheme);
        display_width += width;
        if line_ending.is_some() {
            break;
        }
    }

    display
}

fn blob_display_value_at_width(value: &QueryValue, max_width: usize) -> String {
    let mut display = value.display_value();
    if UnicodeWidthStr::width(display.as_str()) <= max_width {
        return display;
    }
    if max_width < 3 {
        return ".".repeat(max_width);
    }

    display.truncate(max_width - 3);
    display.push_str("...");
    display
}

fn blob_display_width(bytes: &[u8]) -> usize {
    let mut width = UnicodeWidthStr::width("BLOB (")
        + decimal_display_width(bytes.len())
        + UnicodeWidthStr::width(" bytes)");
    let preview_bytes = bytes.len().min(BLOB_PREVIEW_BYTES);
    if preview_bytes > 0 {
        width += 1 + preview_bytes * 2 + preview_bytes.saturating_sub(1);
        if bytes.len() > BLOB_PREVIEW_BYTES {
            width += UnicodeWidthStr::width(" ...");
        }
    }
    width
}

fn decimal_display_width(mut value: usize) -> usize {
    let mut width = 1;
    while value >= 10 {
        value /= 10;
        width += 1;
    }
    width
}

fn calculate_ideal_widths_with(
    headers: &[String],
    row_count: usize,
    mut cell_width: impl FnMut(usize, usize) -> Option<usize>,
) -> Vec<u16> {
    const SAMPLE_ROWS: usize = 50;

    headers
        .iter()
        .enumerate()
        .map(|(col_idx, header)| {
            let mut max_width = UnicodeWidthStr::width(header.as_str());

            let sample_size = row_count.min(SAMPLE_ROWS);
            for row_idx in 0..sample_size {
                if let Some(width) = cell_width(row_idx, col_idx) {
                    max_width = max_width.max(width);
                }
            }

            let max_width = max_width.min(MAX_COL_WIDTH as usize) as u16;
            (max_width + PADDING).clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        })
        .collect()
}

fn cell_edit_line_with_cursor(
    text: &str,
    cursor: usize,
    max_width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let (start, visible) = input_viewport(text, cursor, 0, max_width, true);
    Line::from(text_cursor_spans(
        visible,
        cursor - start,
        0,
        max_width,
        theme,
    ))
}

fn truncate_cell(s: &str, max_width: usize) -> String {
    let first_line = s.lines().next().unwrap_or(s);
    truncate_to_width(first_line, max_width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    mod scrolling {
        use super::*;
        use std::sync::Arc;
        use std::time::Duration;

        use crate::app::model::shared::render_output::PaneArea;
        use crate::app::update::action::{Action, ScrollAmount, ScrollDirection, ScrollTarget};
        use crate::app::update::reducer::reduce;
        use crate::shell::layout::MainLayout;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        fn state_with_rows(count: usize) -> AppState {
            let mut state = AppState::new("test".to_string());
            let rows = (1..=count).map(|i| vec![format!("row_{i:02}")]).collect();
            state
                .query
                .set_current_result(Arc::new(QueryResult::success(
                    String::new(),
                    vec!["id".to_string()],
                    rows,
                    1,
                    QuerySource::Preview,
                )));
            state
        }

        fn scroll(
            state: &mut AppState,
            amount: ScrollAmount,
            direction: ScrollDirection,
            now: Instant,
        ) {
            reduce(
                state,
                Action::Scroll {
                    target: ScrollTarget::Result,
                    direction,
                    amount,
                },
                now,
            );
        }

        fn draw_layout(state: &mut AppState, height: u16, now: Instant) -> (Vec<String>, PaneArea) {
            let mut terminal = Terminal::new(TestBackend::new(100, height)).unwrap();
            let mut output = None;
            terminal
                .draw(|frame| output = Some(MainLayout::render(frame, state, None, now)))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let lines = (0..height)
                .map(|y| {
                    (0..100)
                        .map(|x| buffer.cell((x, y)).unwrap().symbol())
                        .collect()
                })
                .collect();
            let output = output.unwrap();
            let area = output.browse.pane_areas.result.unwrap();
            state.apply_render_output(output);
            (lines, area)
        }

        #[rstest]
        #[case(12, 36, 11)]
        #[case(3, 17, 2)]
        fn half_page_with_one_hidden_row_moves_rows_and_thumb_to_bottom(
            #[case] rows: usize,
            #[case] height: u16,
            #[case] visible: u16,
        ) {
            let now = Instant::now();
            let mut state = state_with_rows(rows);
            let (top, area) = draw_layout(&mut state, height, now);
            assert_eq!(area.height, visible + 5);

            scroll(
                &mut state,
                ScrollAmount::HalfPage,
                ScrollDirection::Down,
                now,
            );
            let (bottom, _) = draw_layout(&mut state, height, now);

            assert!(top[usize::from(area.y + 2)].contains("row_01"));
            assert!(top[usize::from(area.y + visible + 1)].contains(&format!("row_{visible:02}")));
            assert!(bottom[usize::from(area.y + 2)].contains("row_02"));
            assert!(bottom[usize::from(area.y + visible + 1)].contains(&format!("row_{rows:02}")));
            let thumb_row = |lines: &[String]| {
                (area.y..area.y + area.height)
                    .position(|y| {
                        lines[usize::from(y)]
                            .chars()
                            .nth(usize::from(area.x + area.width - 2))
                            == Some('┃')
                    })
                    .unwrap()
            };
            assert!(thumb_row(&top) < thumb_row(&bottom));
        }

        #[test]
        fn horizontal_scroll_slides_headers_and_values_together_and_reverses_in_place() {
            let mut state = AppState::new("test".into());
            let columns = (0..12).map(|i| format!("field_{i:02}")).collect();
            let row = (0..12).map(|i| format!("value_{i:02}_abcdef")).collect();
            state
                .query
                .set_current_result(Arc::new(QueryResult::success(
                    String::new(),
                    columns,
                    vec![row],
                    0,
                    QuerySource::Adhoc,
                )));
            state.motion.enable();
            let start = Instant::now();
            let (initial, area) = draw_layout(&mut state, 36, start);
            let column_x = |lines: &[String]| {
                let x = |y: u16, text| {
                    let line = &lines[usize::from(y)];
                    line[..line.find(text).unwrap()].width()
                };
                let header = x(area.y + 1, "field_01");
                assert_eq!(header, x(area.y + 2, "value_01"));
                header
            };

            scroll(
                &mut state,
                ScrollAmount::Line,
                ScrollDirection::Right,
                start,
            );
            let (first, _) = draw_layout(&mut state, 36, start);
            assert_eq!(column_x(&first), column_x(&initial));
            let midway = start + Duration::from_millis(32);
            let (middle, _) = draw_layout(&mut state, 36, midway);
            // Two frames in, a single keypress should still have most of the column to travel.
            let step_width = column_x(&initial) - usize::from(area.x + 1);
            let moved = column_x(&initial) - column_x(&middle);
            assert!(moved > 0 && moved * 2 < step_width);

            scroll(
                &mut state,
                ScrollAmount::Line,
                ScrollDirection::Left,
                midway,
            );
            let (reversed, _) = draw_layout(&mut state, 36, midway);
            assert_eq!(middle, reversed);
            let (back, _) = draw_layout(&mut state, 36, midway + Duration::from_secs(1));
            assert_eq!(back, initial);

            let later = midway + Duration::from_secs(2);
            scroll(
                &mut state,
                ScrollAmount::Line,
                ScrollDirection::Right,
                later,
            );
            let (settled, _) = draw_layout(&mut state, 36, later + Duration::from_secs(1));
            assert_eq!(column_x(&settled), usize::from(area.x + 1));
        }

        #[test]
        fn horizontal_scroll_reaches_the_last_column_when_total_width_exceeds_u16() {
            let mut state = AppState::new("test".to_string());
            let columns: Vec<_> = (0..327).map(|i| format!("field_{i:03}")).collect();
            // Including padding and separators, the row needs 65,558 cells (22 after u16 wrap).
            let mut row = vec!["x".repeat(198); columns.len()];
            row[326] = "z".repeat(30);
            state
                .query
                .set_current_result(Arc::new(QueryResult::success(
                    String::new(),
                    columns,
                    vec![row],
                    0,
                    QuerySource::Adhoc,
                )));

            let now = Instant::now();
            let (first, _) = draw_layout(&mut state, 36, now);
            assert!(first.iter().any(|line| line.contains("field_000")));
            assert!(!first.iter().any(|line| line.contains("field_326")));
            for _ in 0..327 {
                scroll(&mut state, ScrollAmount::Line, ScrollDirection::Right, now);
            }
            let (last, _) = draw_layout(&mut state, 36, now);
            assert!(last.iter().any(|line| line.contains("field_326")));
            assert!(last.iter().any(|line| line.contains("zzzzz")));
        }

        #[test]
        fn focus_and_terminal_resize_fill_the_expanded_result_pane() {
            let now = Instant::now();
            for focus in [true, false] {
                let mut state = state_with_rows(31);
                let (_, area) = draw_layout(&mut state, 36, now);
                assert_eq!(area.height, 16);
                scroll(&mut state, ScrollAmount::ToEnd, ScrollDirection::Down, now);
                let (bottom, area) = draw_layout(&mut state, 36, now);
                assert!(bottom[usize::from(area.y + 2)].contains("row_21"));
                assert!(bottom[usize::from(area.y + 12)].contains("row_31"));

                if focus {
                    reduce(&mut state, Action::ToggleFocus, now);
                }
                let (expanded, area) = draw_layout(&mut state, if focus { 36 } else { 70 }, now);
                assert_eq!(area.height, 33);
                assert!(expanded[usize::from(area.y + 2)].contains("row_04"));
                assert!(expanded[usize::from(area.y + 29)].contains("row_31"));
                assert_eq!(state.result_interaction.scroll_offset(), 3);

                scroll(&mut state, ScrollAmount::Line, ScrollDirection::Up, now);
                let (scrolled, area) = draw_layout(&mut state, if focus { 36 } else { 70 }, now);
                assert!(scrolled[usize::from(area.y + 2)].contains("row_03"));
                assert!(scrolled[usize::from(area.y + 29)].contains("row_30"));
            }
        }

        #[test]
        fn enlarging_during_scroll_animation_matches_next_scroll_origin() {
            let now = Instant::now();
            let mut state = state_with_rows(31);
            state.motion.enable();
            draw_layout(&mut state, 36, now);
            scroll(&mut state, ScrollAmount::ToEnd, ScrollDirection::Down, now);
            let expanded_at = now + Duration::from_millis(1);
            reduce(&mut state, Action::ToggleFocus, expanded_at);

            let (expanded, area) = draw_layout(&mut state, 36, expanded_at);
            assert!(expanded[usize::from(area.y + 2)].contains("row_04"));
            assert!(expanded[usize::from(area.y + 29)].contains("row_31"));
            assert_eq!(state.result_interaction.scroll_offset(), 3);

            scroll(
                &mut state,
                ScrollAmount::Line,
                ScrollDirection::Up,
                expanded_at,
            );
            let (scrolled, area) = draw_layout(&mut state, 36, expanded_at);
            assert!(scrolled[usize::from(area.y + 2)].contains("row_03"));
            assert!(scrolled[usize::from(area.y + 29)].contains("row_30"));
        }

        #[test]
        fn enlarging_during_scroll_to_start_stops_at_its_target() {
            let now = Instant::now();
            let mut state = state_with_rows(31);
            state.motion.enable();
            draw_layout(&mut state, 36, now);
            scroll(&mut state, ScrollAmount::ToEnd, ScrollDirection::Down, now);
            let later = now + Duration::from_secs(1);
            draw_layout(&mut state, 36, later);
            scroll(
                &mut state,
                ScrollAmount::ToStart,
                ScrollDirection::Up,
                later,
            );
            let expanded_at = later + Duration::from_millis(1);
            reduce(&mut state, Action::ToggleFocus, expanded_at);

            let (expanded, area) = draw_layout(&mut state, 36, expanded_at);
            assert!(expanded[usize::from(area.y + 2)].contains("row_01"));
            let (next_frame, area) = draw_layout(&mut state, 36, expanded_at);
            assert!(next_frame[usize::from(area.y + 2)].contains("row_01"));
            scroll(
                &mut state,
                ScrollAmount::Line,
                ScrollDirection::Down,
                expanded_at,
            );
            let (scrolled, area) = draw_layout(&mut state, 36, expanded_at);
            assert!(scrolled[usize::from(area.y + 2)].contains("row_02"));
        }
    }

    fn calculate_ideal_widths(headers: &[String], rows: &[Vec<String>]) -> Vec<u16> {
        calculate_ideal_widths_with(headers, rows.len(), |row_idx, col_idx| {
            rows.get(row_idx)
                .and_then(|row| row.get(col_idx))
                .map(|cell| UnicodeWidthStr::width(cell.lines().next().unwrap_or(cell)))
        })
    }

    mod row_count_display {
        use super::*;

        #[rstest]
        #[case(0, "0 rows")]
        #[case(1, "1 row")]
        #[case(5, "5 rows")]
        fn formats_row_count(#[case] count: usize, #[case] expected: &str) {
            assert_eq!(format_row_count(count), expected);
        }
    }

    mod display_values {
        use super::*;
        use crate::theme::DEFAULT_THEME;

        #[test]
        fn only_typed_null_and_empty_text_get_grid_labels() {
            let typed = QueryResult::success_with_values(
                String::new(),
                vec!["v".into()],
                vec![
                    vec![QueryValue::Null],
                    vec![QueryValue::text("")],
                    vec![QueryValue::text("NULL")],
                    vec![QueryValue::text(EMPTY_LABEL)],
                ],
                0,
                QuerySource::Preview,
            );
            let wide = GridColumn::new(0, 20);
            let narrow = GridColumn::new(0, 4);
            let marker = |label| {
                Cell::from(label)
                    .fg(DEFAULT_THEME.semantic.text.secondary)
                    .italic()
            };
            assert_eq!(
                result_cell(&typed, 0, wide, &DEFAULT_THEME),
                marker("(null)")
            );
            assert_eq!(
                result_cell(&typed, 1, wide, &DEFAULT_THEME),
                marker("(empty)")
            );
            assert_eq!(result_cell(&typed, 0, narrow, &DEFAULT_THEME), marker("∅"));
            assert_eq!(result_cell(&typed, 1, narrow, &DEFAULT_THEME), marker("''"));
            assert_eq!(
                result_cell(&typed, 2, wide, &DEFAULT_THEME),
                Cell::from("NULL")
            );
            assert_eq!(
                result_cell(&typed, 3, wide, &DEFAULT_THEME),
                Cell::from(EMPTY_LABEL)
            );
            assert_eq!(display_width_at(&typed, 1, 0), Some(EMPTY_LABEL.width()));

            let plain = QueryResult::success(
                String::new(),
                vec!["v".into()],
                vec![vec![String::new()], vec!["NULL".into()]],
                0,
                QuerySource::Preview,
            );
            assert_eq!(result_cell(&plain, 0, wide, &DEFAULT_THEME), Cell::from(""));
            assert_eq!(
                result_cell(&plain, 1, wide, &DEFAULT_THEME),
                Cell::from("NULL")
            );
        }

        #[test]
        fn width_limited_display_avoids_materializing_the_full_nul_text() {
            let value = QueryValue::text("a\0bcdef");

            assert_eq!(
                query_value_cell(&value, GridColumn::new(0, 6), &DEFAULT_THEME),
                Cell::from("a\\0...")
            );
        }

        #[rstest]
        #[case("日abc", false, 4, "a...")]
        #[case("👨‍👩‍👧‍👦abc", false, 4, "a...")]
        #[case("日本a語", false, 6, "日a...")]
        #[case("ab\u{200b}cde", false, 4, "a\u{200b}...")]
        #[case("日\0abc", true, 6, "日a...")]
        #[case("لاabc", false, 4, "ل...")]
        #[case("abc\nhidden", false, 3, "abc")]
        #[case("abc\r\nhidden", true, 4, "abc\r")]
        #[case("abc\r\nhidden", false, 3, "...")]
        #[case("\nignored", true, 0, "")]
        fn truncation_preserves_mixed_width_selection(
            #[case] value: &str,
            #[case] escape_nul: bool,
            #[case] max_width: usize,
            #[case] expected: &str,
        ) {
            assert_eq!(
                truncate_display_text(value, escape_nul, max_width),
                expected
            );
        }

        #[test]
        fn display_width_handles_large_nul_text_and_blob_without_display_materialization() {
            const SIZE: usize = 1024 * 1024;
            let text = format!("{}\0tail", "a".repeat(SIZE));
            let blob = vec![0xAB; SIZE];
            let result = QueryResult::success_with_values(
                "SELECT body, payload".to_string(),
                vec!["body".to_string(), "payload".to_string()],
                vec![vec![QueryValue::text(text), QueryValue::Blob(blob)]],
                0,
                QuerySource::Adhoc,
            );

            assert_eq!(display_width_at(&result, 0, 0), Some(SIZE + 6));
            assert_eq!(
                display_width_at(&result, 0, 1),
                Some("BLOB (1048576 bytes) AB AB AB AB AB AB AB AB ...".len())
            );
        }

        #[test]
        fn display_width_counts_zwj_emoji_as_one_sequence() {
            assert_eq!(query_value_display_width(&QueryValue::text("👨‍👩‍👧‍👦")), 2);
        }
    }

    mod calculate_ideal_widths_tests {
        use super::*;

        #[test]
        fn empty_headers_returns_empty_vec() {
            let headers: Vec<String> = vec![];
            let rows: Vec<Vec<String>> = vec![];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 0);
        }

        #[test]
        fn single_column_uses_header_width_plus_padding() {
            let headers = vec!["name".to_string()];
            let rows: Vec<Vec<String>> = vec![];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 1);
            // "name" = 4 chars + 2 padding = 6
            assert_eq!(result[0], 6);
        }

        #[test]
        fn uses_max_of_header_and_cell_widths() {
            let headers = vec!["id".to_string(), "name".to_string()];
            let rows = vec![
                vec!["1".to_string(), "Alice".to_string()],
                vec!["2".to_string(), "Bob".to_string()],
            ];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 2);
            // id: max(2, 1) + 2 = 4
            assert_eq!(result[0], 4);
            // name: max(4, 5) + 2 = 7
            assert_eq!(result[1], 7);
        }

        #[test]
        fn respects_max_width_constraint() {
            let headers = vec!["description".to_string()];
            let long_text = "a".repeat(300);
            let rows = vec![vec![long_text]];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 1);
            // Should be capped at MAX_COL_WIDTH (200)
            assert_eq!(result[0], 200);
        }

        #[test]
        fn handles_multibyte_characters_correctly() {
            let headers = vec!["名前".to_string()];
            let rows = vec![vec!["日本語テスト".to_string()]];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 1);
            // "日本語テスト" = 6 chars × 2 cells + 2 padding = 14
            assert_eq!(result[0], 14);
        }

        #[test]
        fn only_considers_first_line_for_multiline_cells() {
            let headers = vec!["text".to_string()];
            let rows = vec![vec![
                "short\nvery long second line that should be ignored".to_string(),
            ]];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 1);
            // "short" = 5 chars, max(4, 5) + 2 = 7
            assert_eq!(result[0], 7);
        }

        #[test]
        fn handles_multiple_columns_independently() {
            let headers = vec!["id".to_string(), "name".to_string(), "email".to_string()];
            let rows = vec![
                vec![
                    "1".to_string(),
                    "Alice".to_string(),
                    "alice@example.com".to_string(),
                ],
                vec![
                    "22".to_string(),
                    "Bob Smith Jr.".to_string(),
                    "bob@ex.com".to_string(),
                ],
            ];

            let result = calculate_ideal_widths(&headers, &rows);

            assert_eq!(result.len(), 3);
            // id: max(2, 2) + 2 = 4
            assert_eq!(result[0], 4);
            // name: max(4, 13) + 2 = 15
            assert_eq!(result[1], 15);
            // email: max(5, 17) + 2 = 19
            assert_eq!(result[2], 19);
        }

        #[test]
        fn typed_values_supply_display_widths_without_display_rows() {
            let result = QueryResult::success_with_values(
                "SELECT body".to_string(),
                vec!["body".to_string()],
                vec![vec![QueryValue::text("hello")]],
                0,
                QuerySource::Preview,
            );

            assert_eq!(calculate_result_ideal_widths(&result), vec![7]);
            assert_eq!(result.display_value_ref_at(0, 0).as_deref(), Some("hello"));
            assert_eq!(result.display_row_at(0), Some(vec!["hello".to_string()]));
        }
    }

    #[test]
    fn short_string_returns_unchanged() {
        let result = truncate_cell("hello", 10);

        assert_eq!(result, "hello");
    }

    #[test]
    fn exact_length_returns_unchanged() {
        let result = truncate_cell("hello", 5);

        assert_eq!(result, "hello");
    }

    #[test]
    fn long_string_truncates_with_ellipsis() {
        let result = truncate_cell("hello world", 8);

        assert_eq!(result, "hello...");
    }

    #[test]
    fn multibyte_truncates_by_display_width() {
        let result = truncate_cell("こんにちは世界", 5);

        assert_eq!(result, "こ...");
    }

    #[rstest]
    #[case("日本語テスト", 12, "日本語テスト")]
    #[case("日本語テスト", 10, "日本語...")]
    #[case("日本語テスト", 5, "日...")]
    #[case("日本語テスト", 4, "...")]
    #[case("SELECT * FROM 日本語テーブル", 15, "SELECT * FRO...")]
    fn multibyte_truncation_is_safe(
        #[case] input: &str,
        #[case] max: usize,
        #[case] expected: &str,
    ) {
        use unicode_width::UnicodeWidthStr;

        let result = truncate_cell(input, max);

        assert_eq!(result, expected);
        assert!(UnicodeWidthStr::width(result.as_str()) <= max);
    }

    #[test]
    fn newline_shows_first_line_only() {
        let result = truncate_cell("first\nsecond\nthird", 20);

        assert_eq!(result, "first");
    }

    #[test]
    fn newline_with_truncation_applies_to_first_line() {
        let result = truncate_cell("this is a long first line\nsecond", 10);

        assert_eq!(result, "this is...");
    }

    #[test]
    fn empty_string_returns_empty() {
        let result = truncate_cell("", 10);

        assert_eq!(result, "");
    }

    #[test]
    fn zero_width_returns_empty() {
        let result = truncate_cell("hello", 0);

        assert_eq!(result, "");
    }

    #[rstest]
    #[case(1, ".")]
    #[case(2, "..")]
    #[case(3, "...")]
    #[case(4, "h...")]
    #[case(5, "he...")]
    fn small_widths_stay_within_contract(#[case] max: usize, #[case] expected: &str) {
        let result = truncate_cell("hello world", max);

        assert_eq!(result, expected);
    }
}
