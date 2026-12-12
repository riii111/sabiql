use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use sabiql_app::model::shared::settings::ClipboardBackend;

use crate::app::model::app_state::AppState;
use crate::app::model::shared::render_output::{ModalTab, PaneArea};
use crate::app::model::shared::settings::{IconMode, KeymapPreset, SettingsSection};
use crate::app::model::shared::theme_id::ThemeId;
use crate::features::settings::hints::settings_modal_hint_bar;
use crate::primitives::atoms::Icon;
use crate::primitives::molecules::{push_modal_tab, render_modal, tab_span};
use crate::theme::{ThemePalette, palette_for};

pub(crate) struct SettingsOverlay;

impl SettingsOverlay {
    pub(crate) fn render(
        frame: &mut Frame,
        state: &AppState,
        theme: &ThemePalette,
        hits: &mut Vec<(ModalTab, PaneArea)>,
    ) {
        let terminal = frame.area();
        let width = (u32::from(terminal.width) * 3 / 5).clamp(66, 110) as u16;
        let width = width.min(terminal.width);
        let side_by_side = width >= 52;
        let height = if side_by_side {
            (u32::from(terminal.height) * 2 / 5).clamp(8, 20) as u16
        } else {
            13
        };
        let roomy = side_by_side && height >= 14 && width >= 76;
        let (_, inner) = render_modal(
            frame,
            Constraint::Length(width),
            Constraint::Length(height),
            " Settings ",
            settings_modal_hint_bar(state, width.saturating_sub(2)),
            theme,
        );
        let section = state.settings.section();
        let [tabs, body] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)])
            .spacing(u16::from(roomy))
            .areas(inner.inner(if roomy {
                Margin::new(3, 1)
            } else {
                Margin::new(1, 0)
            }));
        let mut line = Line::default();
        for tab in SettingsSection::ALL
            .into_iter()
            .filter(|&tab| tabs.width >= 30 || tab == section)
        {
            push_modal_tab(
                &mut line,
                tabs,
                hits,
                ModalTab::Settings(tab),
                tab_span(format!(" {} ", tab.label()), tab == section, theme),
            );
        }
        frame.render_widget(Paragraph::new(line), tabs);

        let [options, preview] = if side_by_side {
            Layout::horizontal([
                Constraint::Length((body.width / 3).max(24)),
                Constraint::Fill(1),
            ])
            .spacing(if roomy { 3 } else { 1 })
            .areas(body)
        } else {
            // Keep all four icon choices visible before assigning space to the sample.
            Layout::vertical([
                Constraint::Fill(1),
                Constraint::Length(body.height.saturating_sub(5).min(5)),
            ])
            .areas(body)
        };

        let (list, mut selection) = match section {
            SettingsSection::Appearance => option_list(
                "Theme",
                ThemeId::ALL,
                state.settings.selected_theme(),
                state.settings.previous_theme(),
                ThemeId::label,
                theme,
            ),
            SettingsSection::Keymap => option_list(
                "Keymap preset",
                KeymapPreset::ALL,
                state.settings.selected_keymap_preset(),
                state.settings.saved_keymap_preset(),
                KeymapPreset::label,
                theme,
            ),
            SettingsSection::Icons => option_list(
                "Icon set",
                IconMode::ALL,
                state.settings.selected_icon_mode(),
                state.settings.saved_icon_mode(),
                IconMode::label,
                theme,
            ),
            SettingsSection::Clipboard => option_list(
                "Clipboard",
                ClipboardBackend::ALL,
                state.settings.selected_clipboard_backend(),
                state.settings.saved_clipboard_backend(),
                ClipboardBackend::label,
                theme,
            ),
        };
        frame.render_stateful_widget(list, options, &mut selection);
        if matches!(
            section,
            SettingsSection::Icons | SettingsSection::Appearance
        ) && preview.height >= 5
        {
            render_schema_preview(
                frame,
                preview,
                state.settings.selected_icon_mode(),
                palette_for(state.settings.selected_theme()),
            );
        }
    }
}

fn option_list<T: Copy + Eq, const N: usize>(
    title: &'static str,
    options: [T; N],
    selected: T,
    saved: T,
    label: impl Fn(T) -> &'static str,
    theme: &ThemePalette,
) -> (List<'static>, ListState) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(theme.modal_border_style())
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.component.navigation.section_header)
                .add_modifier(Modifier::BOLD),
        ));
    let items = options.iter().map(|&option| {
        let mut line = Line::from(label(option));
        if option == saved {
            line.push_span(Span::styled(
                "  saved",
                Style::default().fg(theme.semantic.text.secondary),
            ));
        }
        ListItem::new(line)
    });
    let list = List::new(items)
        .block(block)
        .style(Style::default().fg(theme.semantic.text.secondary))
        .highlight_symbol("▸ ")
        .highlight_style(theme.picker_selected_style());
    let selection =
        ListState::default().with_selected(options.iter().position(|&option| option == selected));
    (list, selection)
}

fn render_schema_preview(frame: &mut Frame, area: Rect, mode: IconMode, theme: &ThemePalette) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Schema preview ")
        .border_style(theme.panel_border_style(true, false));
    let rows = [
        (Icon::Table, "orders", " ", theme.picker_selected_style()),
        (
            Icon::PrimaryKey,
            "id",
            "   ",
            Style::default().fg(theme.semantic.text.accent),
        ),
        (
            Icon::Column,
            "total",
            "   ",
            Style::default().fg(theme.semantic.text.secondary),
        ),
        (
            Icon::ForeignKey,
            "customer_id",
            "   ",
            Style::default().fg(theme.semantic.text.accent),
        ),
        (
            Icon::View,
            "open_orders",
            " ",
            Style::default().fg(theme.semantic.text.primary),
        ),
    ];
    let row_count = if area.height >= 9 { rows.len() } else { 3 };
    let lines: Vec<_> = rows
        .into_iter()
        .take(row_count)
        .map(|(icon, label, indent, style)| {
            Line::styled(format!("{indent}{}{label}", icon.prefix(mode)), style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
