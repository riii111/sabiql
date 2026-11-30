use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use crate::app::model::app_state::AppState;
use crate::app::model::shared::settings::{IconMode, KeymapPreset, SettingsSection};
use crate::app::model::shared::theme_id::ThemeId;
use crate::features::settings::hints::settings_modal_hint_bar;
use crate::primitives::atoms::Icon;
use crate::primitives::molecules::{render_modal, tab_span};
use crate::theme::{ThemePalette, palette_for};

pub(crate) struct SettingsOverlay;

impl SettingsOverlay {
    pub(crate) fn render(frame: &mut Frame, state: &AppState, theme: &ThemePalette) {
        let width = frame.area().width.min(66);
        let side_by_side = width >= 52;
        let (_, inner) = render_modal(
            frame,
            Constraint::Length(width),
            Constraint::Length(if side_by_side { 8 } else { 13 }),
            " Settings ",
            settings_modal_hint_bar(state, width.saturating_sub(2)),
            theme,
        );
        let section = state.settings.section();
        let [tabs, body] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)])
            .areas(inner.inner(Margin::new(1, 0)));
        let tab_labels = SettingsSection::ALL
            .into_iter()
            .filter(|&tab| tabs.width >= 30 || tab == section)
            .map(|tab| tab_span(format!(" {} ", tab.label()), tab == section, theme));
        frame.render_widget(Paragraph::new(Line::from_iter(tab_labels)), tabs);

        let [options, preview] = if side_by_side {
            Layout::horizontal([Constraint::Length(24), Constraint::Fill(1)])
                .spacing(1)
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
        };
        frame.render_stateful_widget(list, options, &mut selection);
        if section != SettingsSection::Keymap && preview.height >= 5 {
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
    let lines = [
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
    ]
    .map(|(icon, label, indent, style)| {
        Line::styled(format!("{indent}{}{label}", icon.prefix(mode)), style)
    });
    frame.render_widget(Paragraph::new(Vec::from(lines)).block(block), area);
}
