use crate::primitives::atoms::render_empty_state;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table as RatatuiTable, Wrap};

use crate::app::model::app_state::AppState;
use crate::app::model::browse::inspector_view_model::{
    InspectorColumnRow, InspectorForeignKeyRow, InspectorIndexRow, InspectorInfoRow,
    InspectorLoadState, InspectorRlsRow, InspectorSection, InspectorViewModel,
};
use crate::app::model::shared::engine_feature_profile::InspectorInfoField;
use crate::app::model::shared::flash_timer::{FlashId, FlashTimerStore};
use crate::app::model::shared::focused_pane::FocusedPane;
use crate::app::model::shared::inspector_tab::InspectorTab;
use crate::app::model::shared::motion::ScrolledPane;
use crate::app::model::shared::render_output::{InspectorLayout, PaneArea};
use crate::app::model::shared::settings::IconMode;
use crate::app::model::shared::viewport::{
    ColumnWidthConfig, MAX_COL_WIDTH, SelectionContext, ViewportPlan, select_viewport_columns,
    widths_fingerprint,
};
use crate::app::policy::column::column_generation_kind_label;
use crate::primitives::atoms::Icon;
use crate::primitives::atoms::{apply_yank_flash, panel_block};
use crate::primitives::utils::text_utils::{
    MIN_COL_WIDTH, PADDING, calculate_header_min_widths, truncate_to_width, truncate_with_offset,
};
use crate::theme::ThemePalette;

pub(crate) struct Inspector;

#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Inspector column display options are independent UI columns"
)]
struct ColumnDisplayOptions {
    icon_mode: IconMode,
    read_only: bool,
    character_set: bool,
    collation: bool,
    generation: bool,
}

impl Inspector {
    pub(crate) fn render(
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        now: Instant,
        theme: &ThemePalette,
    ) -> InspectorLayout {
        let is_focused = state.ui.focused_pane() == FocusedPane::Inspector;
        let [tab_area, content_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        let view_model = state.inspector_view_model();

        let tab_areas =
            Self::render_tab_bar(frame, tab_area, view_model.active_tab(), state, theme);
        let viewport_plan = Self::render_content(
            frame,
            content_area,
            state,
            &view_model,
            is_focused,
            now,
            theme,
        );
        InspectorLayout {
            viewport_plan,
            tab_areas,
            pane_height: area.height,
        }
    }

    fn render_tab_bar(
        frame: &mut Frame,
        area: Rect,
        active_tab: InspectorTab,
        state: &AppState,
        theme: &ThemePalette,
    ) -> Vec<(InspectorTab, PaneArea)> {
        let tabs = state
            .session
            .active_engine_feature_profile()
            .supported_inspector_tabs();
        let full_label = |tab: InspectorTab| match tab {
            InspectorTab::Columns => "Columns",
            InspectorTab::Indexes => "Indexes",
            InspectorTab::ForeignKeys => "Foreign keys",
            InspectorTab::Triggers => "Triggers",
            _ => tab.display_name(),
        };
        let width = usize::from(area.width);
        // Two end cells per tab and one gap between tabs. All captions are ASCII.
        let strip_width = |label: fn(InspectorTab) -> &'static str| {
            tabs.iter()
                .map(|&tab| label(tab).len() + 3)
                .sum::<usize>()
                .saturating_sub(1)
        };
        let label: fn(InspectorTab) -> &'static str = if strip_width(full_label) <= width {
            full_label
        } else {
            InspectorTab::display_name
        };

        let mut hits = Vec::with_capacity(tabs.len());
        let mut draw = |tab, caption: String, rect: Rect| {
            let style = if tab == active_tab {
                theme.picker_selected_style()
            } else {
                Style::default().fg(theme.semantic.text.secondary)
            };
            frame.render_widget(Span::styled(caption, style), rect);
            hits.push((
                tab,
                PaneArea {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                },
            ));
        };
        if strip_width(label) <= width {
            let mut x = area.x;
            for &tab in tabs {
                let label = label(tab);
                let caption = if tab == active_tab {
                    format!("[{label}]")
                } else {
                    format!(" {label} ")
                };
                let rect = Rect::new(x, area.y, caption.len() as u16, area.height);
                draw(tab, caption, rect);
                x = rect.right().saturating_add(1);
            }
        } else {
            let engine = state.session.active_engine_feature_profile();
            let arrow_width = (area.width / 3).min(3);
            let [prev, current, next] = Layout::horizontal([
                Constraint::Length(arrow_width),
                Constraint::Fill(1),
                Constraint::Length(arrow_width),
            ])
            .areas(area);
            let name = if full_label(active_tab).len() + 2 <= usize::from(current.width) {
                full_label(active_tab)
            } else {
                active_tab.display_name()
            };
            if tabs.len() > 1 {
                draw(engine.prev_inspector_tab(active_tab), "‹".into(), prev);
                draw(engine.next_inspector_tab(active_tab), "›".into(), next);
            }
            draw(active_tab, format!("[{name}]"), current);
        }
        hits
    }

    fn render_content(
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        view_model: &InspectorViewModel,
        is_focused: bool,
        now: Instant,
        theme: &ThemePalette,
    ) -> ViewportPlan {
        let block = panel_block(" [2] Inspector ", is_focused, theme);
        let inner = block.inner(area);
        frame.render_widget(block, area);

        match view_model.load_state() {
            InspectorLoadState::NoTableSelected => {
                render_empty_state(
                    frame,
                    inner,
                    "(select a table)",
                    Style::default().fg(theme.semantic.text.placeholder),
                );
                return ViewportPlan::default();
            }
            InspectorLoadState::Loading => {
                return ViewportPlan::default();
            }
            InspectorLoadState::Error(error) => {
                frame.render_widget(
                    Paragraph::new(format!("Error: {error}"))
                        .style(Style::default().fg(theme.semantic.status.error)),
                    inner,
                );
                return ViewportPlan::default();
            }
            InspectorLoadState::Loaded => {}
        }

        if let Some(empty_state) = view_model.empty_state() {
            render_empty_state(
                frame,
                inner,
                empty_state.message(),
                Style::default().fg(theme.semantic.text.primary),
            );
            return ViewportPlan::default();
        }

        if let Some(reason) = view_model.unavailable_reason() {
            render_empty_state(
                frame,
                inner,
                reason.message(),
                Style::default().fg(theme.semantic.text.placeholder),
            );
            return ViewportPlan::default();
        }

        let scroll_offset = state.motion.scroll_offset(
            ScrolledPane::Inspector,
            state.ui.inspector_scroll_offset,
            now,
        );

        match view_model.section() {
            Some(InspectorSection::Info { rows }) => {
                Self::render_info(frame, inner, rows, scroll_offset, theme);
                ViewportPlan::default()
            }
            Some(InspectorSection::Columns {
                rows,
                show_read_only,
                show_character_set,
                show_collation,
                show_generation,
            }) => {
                let options = ColumnDisplayOptions {
                    icon_mode: state.settings.saved_icon_mode(),
                    read_only: *show_read_only,
                    character_set: *show_character_set,
                    collation: *show_collation,
                    generation: *show_generation,
                };
                Self::render_columns(
                    frame,
                    inner,
                    rows,
                    options,
                    scroll_offset,
                    state.ui.inspector_horizontal_offset,
                    &state.ui.inspector_viewport_plan,
                    theme,
                )
            }
            Some(InspectorSection::Indexes {
                rows,
                show_type,
                show_partial,
                show_details,
            }) => {
                Self::render_indexes(
                    frame,
                    inner,
                    rows,
                    *show_type,
                    *show_partial,
                    *show_details,
                    scroll_offset,
                    theme,
                );
                ViewportPlan::default()
            }
            Some(InspectorSection::ForeignKeys { rows }) => {
                Self::render_foreign_keys(frame, inner, rows, scroll_offset, theme);
                ViewportPlan::default()
            }
            Some(InspectorSection::Rls { rows }) => {
                Self::render_rls(frame, inner, rows, scroll_offset, theme);
                ViewportPlan::default()
            }
            Some(InspectorSection::Triggers { lines }) => Self::render_triggers(
                frame,
                inner,
                lines,
                scroll_offset,
                state.ui.inspector_horizontal_offset,
                theme,
            ),
            Some(InspectorSection::Ddl { rows }) => {
                Self::render_ddl(
                    frame,
                    inner,
                    rows,
                    scroll_offset,
                    &state.flash_timers,
                    now,
                    theme,
                );
                ViewportPlan::default()
            }
            None => ViewportPlan::default(),
        }
    }

    fn render_info(
        frame: &mut Frame,
        area: Rect,
        rows: &[InspectorInfoRow],
        scroll_offset: usize,
        theme: &ThemePalette,
    ) {
        let lines: Vec<Line> = rows
            .iter()
            .map(|row| Self::render_info_field(row.field, row.value.as_deref(), theme))
            .collect();

        let total_lines = lines.len();
        let visible_lines = area.height as usize;

        use crate::primitives::atoms::scroll_indicator::clamp_scroll_offset;
        let clamped_scroll_offset = clamp_scroll_offset(scroll_offset, visible_lines, total_lines);

        let paragraph = Paragraph::new(lines)
            .style(Style::default().fg(theme.semantic.text.primary))
            .wrap(Wrap { trim: false })
            .scroll((clamped_scroll_offset as u16, 0));
        frame.render_widget(paragraph, area);
    }

    fn render_info_field<'a>(
        field: InspectorInfoField,
        value: Option<&'a str>,
        theme: &ThemePalette,
    ) -> Line<'a> {
        let label = match field {
            InspectorInfoField::Owner => "Owner:   ",
            InspectorInfoField::Comment => "Comment: ",
            InspectorInfoField::RowCount => "Rows:    ",
            InspectorInfoField::Schema => "Schema:  ",
            InspectorInfoField::TableName => "Table:   ",
            InspectorInfoField::TableKind => "Kind:    ",
            InspectorInfoField::TableFlags => "Flags:   ",
            InspectorInfoField::Engine => "Engine:  ",
            InspectorInfoField::RowFormat => "Row format: ",
            InspectorInfoField::TableCollation => "Collation:  ",
            InspectorInfoField::CreateOptions => "Create options: ",
        };
        let value = value.map_or_else(
            || {
                Span::styled(
                    "(none)",
                    Style::default().fg(theme.semantic.text.placeholder),
                )
            },
            Span::raw,
        );
        Line::from(vec![Self::info_label(label), value])
    }

    fn info_label(label: &'static str) -> Span<'static> {
        Span::styled(label, Style::default().add_modifier(Modifier::BOLD))
    }

    fn render_columns(
        frame: &mut Frame,
        area: Rect,
        rows: &[InspectorColumnRow],
        options: ColumnDisplayOptions,
        scroll_offset: usize,
        horizontal_offset: usize,
        stored_plan: &ViewportPlan,
        theme: &ThemePalette,
    ) -> ViewportPlan {
        let available_width = area.width.saturating_sub(2);
        let mut headers = vec!["Name", "Type", "Null", "PK"];
        if options.read_only {
            headers.push("Read-only");
        }
        headers.extend(["Default", "Comment"]);
        if options.character_set {
            headers.push("Charset");
        }
        if options.collation {
            headers.push("Collation");
        }
        if options.generation {
            headers.push("Generation");
        }

        let data_rows: Vec<Vec<String>> = rows
            .iter()
            .take(50)
            .map(|row| column_row_cells(row, options))
            .collect();

        let header_min_widths = calculate_header_min_widths(&headers);
        let all_ideal_widths = calculate_column_widths(&headers, &data_rows);
        let fingerprint = widths_fingerprint(&all_ideal_widths, &header_min_widths);
        let plan = if stored_plan.needs_recalculation(available_width, fingerprint) {
            ViewportPlan::calculate(&all_ideal_widths, &header_min_widths, available_width)
        } else {
            stored_plan.clone()
        };

        let clamped_offset = horizontal_offset.min(plan.max_offset);

        let config = ColumnWidthConfig {
            ideal_widths: &all_ideal_widths,
            min_widths: &header_min_widths,
        };
        let ctx = SelectionContext {
            horizontal_offset: clamped_offset,
            available_width,
            fixed_count: plan.column_count,
            max_offset: plan.max_offset,
        };
        let (viewport_indices, viewport_widths) = select_viewport_columns(&config, &ctx);

        if viewport_indices.is_empty() {
            return plan;
        }

        let widths: Vec<Constraint> = viewport_widths
            .iter()
            .map(|&w| Constraint::Length(w))
            .collect();

        // Header row
        let header = Row::new(viewport_indices.iter().map(|&idx| {
            let text = headers.get(idx).copied().unwrap_or("");
            Cell::from(text)
        }))
        .style(
            Style::default()
                .add_modifier(Modifier::UNDERLINED)
                .add_modifier(Modifier::BOLD)
                .fg(theme.semantic.text.primary),
        )
        .height(1);

        // -2: Table header (1) + scroll indicator row at bottom (1)
        // Note: area is already inner (excluding border and tab bar)
        let data_rows_visible = area.height.saturating_sub(2) as usize;
        let scroll_viewport_size = data_rows_visible;
        let total_rows = rows.len();

        let max_scroll_offset = total_rows.saturating_sub(data_rows_visible);
        let clamped_scroll_offset = scroll_offset.min(max_scroll_offset);

        let render_rows: Vec<Row> = rows
            .iter()
            .enumerate()
            .skip(clamped_scroll_offset)
            .take(data_rows_visible)
            .map(|(row_idx, row)| {
                let cells = column_row_cells(row, options);
                let base_style = if (row_idx - clamped_scroll_offset) % 2 == 1 {
                    Style::default().bg(theme.component.table.striped_row_bg)
                } else {
                    Style::default()
                };

                Row::new(viewport_indices.iter().zip(viewport_widths.iter()).map(
                    |(&col_idx, &col_width)| {
                        let text = cells.get(col_idx).map_or("", String::as_str);
                        let display = truncate_to_width(text, col_width as usize);

                        let read_only_col_idx = options.read_only.then_some(4);
                        let comment_col_idx = if options.read_only { 6 } else { 5 };
                        let cell_style = if col_idx == 3 && !text.is_empty() {
                            Style::default().fg(theme.semantic.text.accent)
                        } else if read_only_col_idx == Some(col_idx) && !text.is_empty() {
                            Style::default().fg(theme.semantic.status.warning)
                        } else if col_idx == comment_col_idx {
                            Style::default().fg(theme.semantic.text.muted)
                        } else {
                            Style::default()
                        };
                        Cell::from(display).style(cell_style)
                    },
                ))
                .style(base_style)
            })
            .collect();

        let table_widget = RatatuiTable::new(render_rows, widths)
            .header(header)
            .style(Style::default().fg(theme.semantic.text.primary));
        frame.render_widget(table_widget, area);

        use crate::primitives::atoms::scroll_indicator::{
            HorizontalScrollParams, VerticalScrollParams, render_horizontal_scroll_indicator,
            render_vertical_scroll_indicator_bar,
        };
        let has_h_scroll = plan.has_horizontal_scroll();
        render_vertical_scroll_indicator_bar(
            frame,
            area,
            VerticalScrollParams {
                position: clamped_scroll_offset,
                viewport_size: scroll_viewport_size,
                total_items: total_rows,
                has_horizontal_scrollbar: has_h_scroll,
            },
            theme,
        );
        render_horizontal_scroll_indicator(
            frame,
            area,
            HorizontalScrollParams {
                position: clamped_offset,
                viewport_size: plan.indicator_viewport_size(),
                total_items: headers.len(),
                label: "col",
            },
            theme,
        );

        plan
    }

    fn render_indexes(
        frame: &mut Frame,
        area: Rect,
        rows: &[InspectorIndexRow],
        show_type: bool,
        show_partial: bool,
        has_details: bool,
        scroll_offset: usize,
        theme: &ThemePalette,
    ) {
        let headers = index_headers(show_type, show_partial, has_details);
        // Width sampling sees only the first 50 rows, so row_fn rebuilds text
        // per visible row instead of indexing into the sample
        let data_rows: Vec<Vec<String>> = rows
            .iter()
            .take(50)
            .map(|row| index_row_cells(row, show_type, show_partial, has_details))
            .collect();
        let col_widths = calculate_column_widths(&headers, &data_rows);
        let widths: Vec<Constraint> = col_widths.iter().map(|&w| Constraint::Length(w)).collect();

        use crate::primitives::molecules::{StripedTableConfig, render_striped_table};
        render_striped_table(
            frame,
            area,
            &StripedTableConfig {
                headers: &headers,
                widths: &widths,
                total_items: rows.len(),
                empty_message: "No indexes",
            },
            scroll_offset,
            theme,
            |idx| {
                index_row_cells(&rows[idx], show_type, show_partial, has_details)
                    .into_iter()
                    .map(Cell::from)
                    .collect()
            },
        );
    }

    fn render_foreign_keys(
        frame: &mut Frame,
        area: Rect,
        rows: &[InspectorForeignKeyRow],
        scroll_offset: usize,
        theme: &ThemePalette,
    ) {
        let headers = ["Name", "Columns", "References", "On update", "On delete"];
        // Width sampling sees only the first 50 rows, so row_fn rebuilds text
        // per visible row instead of indexing into the sample
        let data_rows: Vec<Vec<String>> = rows.iter().take(50).map(foreign_key_row_cells).collect();
        let col_widths = calculate_column_widths(&headers, &data_rows);
        let widths: Vec<Constraint> = col_widths.iter().map(|&w| Constraint::Length(w)).collect();

        use crate::primitives::molecules::{StripedTableConfig, render_striped_table};
        render_striped_table(
            frame,
            area,
            &StripedTableConfig {
                headers: &headers,
                widths: &widths,
                total_items: rows.len(),
                empty_message: "No foreign keys",
            },
            scroll_offset,
            theme,
            |idx| {
                foreign_key_row_cells(&rows[idx])
                    .into_iter()
                    .map(Cell::from)
                    .collect()
            },
        );
    }

    fn render_rls(
        frame: &mut Frame,
        area: Rect,
        rows: &[InspectorRlsRow],
        scroll_offset: usize,
        theme: &ThemePalette,
    ) {
        let mut lines = Vec::with_capacity(rows.len());
        for row in rows {
            match row {
                InspectorRlsRow::RlsStatus { enabled, force } => {
                    let status = if *enabled {
                        if *force { "Enabled (FORCE)" } else { "Enabled" }
                    } else {
                        "Disabled"
                    };
                    lines.push(Line::from(vec![
                        Span::raw("Status: "),
                        Span::styled(
                            status,
                            Style::default().fg(if *enabled {
                                theme.semantic.status.success
                            } else {
                                theme.semantic.status.error
                            }),
                        ),
                    ]));
                }
                InspectorRlsRow::RlsSpacer => lines.push(Line::from("")),
                InspectorRlsRow::RlsPoliciesHeading => lines.push(Line::from(Span::styled(
                    "Policies:",
                    Style::default().add_modifier(Modifier::BOLD),
                ))),
                InspectorRlsRow::RlsPolicy {
                    name,
                    command,
                    permissive,
                } => lines.push(Line::from(format!(
                    "  {} ({}) - {}",
                    name,
                    command,
                    if *permissive {
                        "PERMISSIVE"
                    } else {
                        "RESTRICTIVE"
                    }
                ))),
                InspectorRlsRow::RlsPolicyQual(qual) => lines.push(Line::from(format!(
                    "    USING: {}",
                    truncate_to_width(qual, 50)
                ))),
            }
        }

        let total_lines = lines.len();
        let visible_lines = area.height as usize;

        use crate::primitives::atoms::scroll_indicator::{
            VerticalScrollParams, clamp_scroll_offset, render_vertical_scroll_indicator_bar,
        };
        let clamped_scroll_offset = clamp_scroll_offset(scroll_offset, visible_lines, total_lines);

        let paragraph = Paragraph::new(lines)
            .style(Style::default().fg(theme.semantic.text.primary))
            .wrap(Wrap { trim: false })
            .scroll((clamped_scroll_offset as u16, 0));
        frame.render_widget(paragraph, area);

        render_vertical_scroll_indicator_bar(
            frame,
            area,
            VerticalScrollParams {
                position: clamped_scroll_offset,
                viewport_size: visible_lines,
                total_items: total_lines,
                has_horizontal_scrollbar: false,
            },
            theme,
        );
    }

    fn render_triggers(
        frame: &mut Frame,
        area: Rect,
        lines: &[String],
        scroll_offset: usize,
        horizontal_offset: usize,
        theme: &ThemePalette,
    ) -> ViewportPlan {
        use unicode_segmentation::UnicodeSegmentation;
        use unicode_width::UnicodeWidthStr;

        use crate::primitives::atoms::scroll_indicator::{
            VerticalScrollParams, clamp_scroll_offset, render_vertical_scroll_indicator_bar,
        };

        let total_lines = lines.len();
        let has_vertical_scrollbar = total_lines > area.height as usize;
        let content_area = Rect {
            width: area.width.saturating_sub(u16::from(has_vertical_scrollbar)),
            ..area
        };
        let visible_lines = content_area.height as usize;
        let content_width = lines
            .iter()
            .map(|line| {
                line.graphemes(true)
                    .map(UnicodeWidthStr::width)
                    .sum::<usize>()
            })
            .max()
            .unwrap_or_default();
        let clamped_scroll_offset = clamp_scroll_offset(scroll_offset, visible_lines, total_lines);
        let clamped_horizontal_offset = clamp_scroll_offset(
            horizontal_offset,
            content_area.width as usize,
            content_width,
        );

        let visible: Vec<Line> = lines
            .iter()
            .skip(clamped_scroll_offset)
            .take(visible_lines)
            .map(|line| {
                Line::from(truncate_with_offset(
                    line,
                    clamped_horizontal_offset,
                    content_area.width.into(),
                ))
            })
            .collect();
        frame.render_widget(
            Paragraph::new(visible).style(Style::default().fg(theme.semantic.text.primary)),
            content_area,
        );

        if has_vertical_scrollbar {
            render_vertical_scroll_indicator_bar(
                frame,
                area,
                VerticalScrollParams {
                    position: clamped_scroll_offset,
                    viewport_size: visible_lines,
                    total_items: total_lines,
                    has_horizontal_scrollbar: false,
                },
                theme,
            );
        }

        ViewportPlan {
            column_count: 1,
            max_offset: content_width.saturating_sub(content_area.width as usize),
            total_columns: 1,
            available_width: content_area.width,
            widths_fingerprint: 0,
        }
    }

    fn render_ddl(
        frame: &mut Frame,
        area: Rect,
        rows: &[String],
        scroll_offset: usize,
        flash_timers: &FlashTimerStore,
        now: Instant,
        theme: &ThemePalette,
    ) {
        let total_lines = rows.len();
        let visible_lines = area.height as usize;

        use crate::primitives::atoms::scroll_indicator::{
            VerticalScrollParams, clamp_scroll_offset, render_vertical_scroll_indicator_bar,
        };
        let clamped_scroll_offset = clamp_scroll_offset(scroll_offset, visible_lines, total_lines);

        let flash_active = flash_timers.is_active(FlashId::Ddl, now);

        let mut lines: Vec<Line> = rows
            .iter()
            .map(|line| {
                Line::from(line.clone()).style(Style::default().fg(theme.semantic.text.primary))
            })
            .collect();

        apply_yank_flash(&mut lines, flash_active, theme);

        let paragraph = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((clamped_scroll_offset as u16, 0));
        frame.render_widget(paragraph, area);

        render_vertical_scroll_indicator_bar(
            frame,
            area,
            VerticalScrollParams {
                position: clamped_scroll_offset,
                viewport_size: visible_lines,
                total_items: total_lines,
                has_horizontal_scrollbar: false,
            },
            theme,
        );
    }
}

fn index_headers(show_type: bool, show_partial: bool, has_details: bool) -> Vec<&'static str> {
    let mut headers = vec!["Name", "Columns"];
    if show_type {
        headers.push("Type");
    }
    headers.push("Unique");
    if show_partial && has_details {
        headers.push("Partial");
    }
    if has_details {
        headers.push("Detail");
    }
    headers
}

fn column_row_cells(row: &InspectorColumnRow, options: ColumnDisplayOptions) -> Vec<String> {
    let icon = if row.foreign_key {
        Icon::ForeignKey
    } else if row.primary_key {
        Icon::PrimaryKey
    } else {
        Icon::Column
    };
    let mut cells = vec![
        format!("{}{}", icon.prefix(options.icon_mode), row.name),
        row.data_type.clone(),
        checkmark(row.nullable),
        checkmark(row.primary_key),
    ];
    if options.read_only {
        cells.push(row.read_only_reason.clone().unwrap_or_default());
    }
    cells.push(row.default.clone().unwrap_or_default());
    cells.push(row.comment.clone().unwrap_or_default());
    if options.character_set {
        cells.push(row.character_set_name.clone().unwrap_or_default());
    }
    if options.collation {
        cells.push(row.collation_name.clone().unwrap_or_default());
    }
    if options.generation {
        cells.push(generation_display(row));
    }
    cells
}

fn generation_display(row: &InspectorColumnRow) -> String {
    match (row.generation_kind, row.generation_expression.as_deref()) {
        (Some(kind), Some(expression)) => {
            format!("{}: {expression}", column_generation_kind_label(kind))
        }
        (Some(kind), None) => column_generation_kind_label(kind).to_string(),
        (None, Some(expression)) => expression.to_string(),
        (None, None) => String::new(),
    }
}

fn index_row_cells(
    row: &InspectorIndexRow,
    show_type: bool,
    show_partial: bool,
    show_details: bool,
) -> Vec<String> {
    let mut cells = vec![row.name.clone(), row.columns.clone()];
    if show_type {
        cells.push(row.index_type.clone().unwrap_or_default());
    }
    cells.push(checkmark(row.unique));
    if show_partial && show_details {
        cells.push(checkmark(row.partial));
    }
    if show_details {
        cells.push(row.detail.clone().unwrap_or_default());
    }
    cells
}

fn foreign_key_row_cells(row: &InspectorForeignKeyRow) -> Vec<String> {
    vec![
        row.name.clone(),
        row.columns.clone(),
        row.references.clone(),
        row.on_update.clone(),
        row.on_delete.clone(),
    ]
}

fn checkmark(value: bool) -> String {
    if value {
        "✓".to_string()
    } else {
        String::new()
    }
}

fn calculate_column_widths(headers: &[&str], rows: &[Vec<String>]) -> Vec<u16> {
    use unicode_width::UnicodeWidthStr;

    headers
        .iter()
        .enumerate()
        .map(|(col_idx, header)| {
            let mut max_width = UnicodeWidthStr::width(*header);

            for row in rows.iter().take(50) {
                if let Some(cell) = row.get(col_idx) {
                    max_width = max_width.max(UnicodeWidthStr::width(cell.as_str()));
                }
            }

            let max_width = max_width.min(MAX_COL_WIDTH as usize) as u16;
            (max_width + PADDING).clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_headers_match_row_cells_for_all_flag_combinations() {
        let row = InspectorIndexRow {
            name: "idx_users_email".to_string(),
            columns: "email".to_string(),
            index_type: Some("B-tree".to_string()),
            unique: false,
            partial: true,
            detail: Some("CREATE INDEX idx_users_email ON users(email)".to_string()),
        };

        let cases = [
            (
                (false, false, false),
                vec!["Name", "Columns", "Unique"],
                vec!["idx_users_email", "email", ""],
            ),
            (
                (true, false, false),
                vec!["Name", "Columns", "Type", "Unique"],
                vec!["idx_users_email", "email", "B-tree", ""],
            ),
            (
                (false, true, false),
                vec!["Name", "Columns", "Unique"],
                vec!["idx_users_email", "email", ""],
            ),
            (
                (false, false, true),
                vec!["Name", "Columns", "Unique", "Detail"],
                vec![
                    "idx_users_email",
                    "email",
                    "",
                    "CREATE INDEX idx_users_email ON users(email)",
                ],
            ),
            (
                (false, true, true),
                vec!["Name", "Columns", "Unique", "Partial", "Detail"],
                vec![
                    "idx_users_email",
                    "email",
                    "",
                    "✓",
                    "CREATE INDEX idx_users_email ON users(email)",
                ],
            ),
            (
                (true, true, true),
                vec!["Name", "Columns", "Type", "Unique", "Partial", "Detail"],
                vec![
                    "idx_users_email",
                    "email",
                    "B-tree",
                    "",
                    "✓",
                    "CREATE INDEX idx_users_email ON users(email)",
                ],
            ),
        ];

        for ((show_type, show_partial, has_details), expected_headers, expected_cells) in cases {
            let headers = index_headers(show_type, show_partial, has_details);
            let cells = index_row_cells(&row, show_type, show_partial, has_details);

            assert_eq!(headers, expected_headers);
            assert_eq!(
                cells,
                expected_cells
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn column_row_cells_include_optional_columns_for_display_options() {
        let row = InspectorColumnRow {
            name: "id".to_string(),
            data_type: "integer".to_string(),
            nullable: false,
            primary_key: true,
            foreign_key: false,
            read_only_reason: Some("read-only".to_string()),
            default: Some("default".to_string()),
            comment: Some("comment".to_string()),
            character_set_name: Some("charset".to_string()),
            collation_name: Some("collation".to_string()),
            generation_expression: Some("generation".to_string()),
            generation_kind: None,
        };

        let cases = [
            (
                (false, false, false, false),
                vec!["id", "integer", "", "✓", "default", "comment"],
            ),
            (
                (true, false, false, false),
                vec!["id", "integer", "", "✓", "read-only", "default", "comment"],
            ),
            (
                (false, true, false, false),
                vec!["id", "integer", "", "✓", "default", "comment", "charset"],
            ),
            (
                (false, false, true, false),
                vec!["id", "integer", "", "✓", "default", "comment", "collation"],
            ),
            (
                (false, false, false, true),
                vec!["id", "integer", "", "✓", "default", "comment", "generation"],
            ),
            (
                (true, true, true, true),
                vec![
                    "id",
                    "integer",
                    "",
                    "✓",
                    "read-only",
                    "default",
                    "comment",
                    "charset",
                    "collation",
                    "generation",
                ],
            ),
        ];

        for ((read_only, character_set, collation, generation), expected) in cases {
            let options = ColumnDisplayOptions {
                icon_mode: IconMode::Off,
                read_only,
                character_set,
                collation,
                generation,
            };

            assert_eq!(column_row_cells(&row, options), expected);
        }
    }

    #[test]
    fn columns_rendering_keeps_rows_after_width_sample_scrollable() {
        use crate::app::model::shared::theme_id::ThemeId;
        use crate::theme::palette_for;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;

        let rows: Vec<_> = (0..51)
            .map(|index| InspectorColumnRow {
                name: if index == 50 {
                    format!("tail_{}", "x".repeat(200))
                } else {
                    format!("column_{index}")
                },
                data_type: "integer".to_string(),
                nullable: true,
                primary_key: false,
                foreign_key: false,
                read_only_reason: None,
                default: None,
                comment: None,
                character_set_name: None,
                collation_name: None,
                generation_expression: None,
                generation_kind: None,
            })
            .collect();
        let options = ColumnDisplayOptions {
            icon_mode: IconMode::Off,
            read_only: false,
            character_set: false,
            collation: false,
            generation: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        let theme = palette_for(ThemeId::Default);

        terminal
            .draw(|frame| {
                Inspector::render_columns(
                    frame,
                    Rect::new(0, 0, 80, 12),
                    &rows,
                    options,
                    50,
                    0,
                    &ViewportPlan::default(),
                    theme,
                );
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        let rendered: String = (0..buffer.area.height)
            .flat_map(|y| {
                (0..buffer.area.width)
                    .map(move |x| buffer.cell((x, y)).unwrap().symbol())
                    .chain(std::iter::once("\n"))
            })
            .collect();

        assert!(rendered.contains("tail_x"));
    }

    #[test]
    fn foreign_key_row_cells_include_referential_actions() {
        let row = InspectorForeignKeyRow {
            name: "fk_users_department".to_string(),
            columns: "department_id".to_string(),
            references: "public.departments(id)".to_string(),
            on_update: "NO ACTION".to_string(),
            on_delete: "CASCADE".to_string(),
        };

        assert_eq!(
            foreign_key_row_cells(&row),
            vec![
                "fk_users_department",
                "department_id",
                "public.departments(id)",
                "NO ACTION",
                "CASCADE",
            ]
        );
    }

    #[test]
    fn trigger_viewport_reaches_the_end_of_long_multiline_sql() {
        use crate::app::model::shared::theme_id::ThemeId;
        use crate::theme::palette_for;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let lines = [
            "Name: audit_changes".to_string(),
            "CREATE TRIGGER audit_changes AFTER UPDATE ON items".to_string(),
            "BEGIN".to_string(),
            format!(
                "    SELECT '{}لا'; END",
                "x".repeat(usize::from(u16::MAX) + 30)
            ),
        ];
        let area = Rect::new(0, 0, 25, 2);
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let theme = palette_for(ThemeId::Default);
        let mut plan = ViewportPlan::default();
        terminal
            .draw(|frame| {
                plan = Inspector::render_triggers(frame, area, &lines, 0, 0, theme);
            })
            .unwrap();
        let first_line: String = (0..plan.available_width)
            .map(|x| terminal.backend().buffer().cell((x, 0)).unwrap().symbol())
            .collect();
        assert_eq!(first_line.trim_end(), "Name: audit_changes");
        assert!(plan.max_offset > usize::from(u16::MAX));

        terminal
            .draw(|frame| {
                Inspector::render_triggers(frame, area, &lines, usize::MAX, plan.max_offset, theme);
            })
            .unwrap();
        let last_line: String = (0..plan.available_width)
            .map(|x| terminal.backend().buffer().cell((x, 1)).unwrap().symbol())
            .collect();
        assert!(last_line.ends_with("'; END"));
    }
}
