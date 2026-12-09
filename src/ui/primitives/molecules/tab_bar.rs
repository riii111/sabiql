use crate::app::model::shared::render_output::{ModalTab, PaneArea};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::ThemePalette;

pub(crate) fn tab_span(
    label: impl Into<String>,
    selected: bool,
    theme: &ThemePalette,
) -> Span<'static> {
    let style = if selected {
        Style::default()
            .fg(theme.component.navigation.tab_active)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        Style::default().fg(theme.component.navigation.tab_inactive)
    };
    Span::styled(label.into(), style)
}

pub(crate) fn push_modal_tab(
    line: &mut Line<'static>,
    area: Rect,
    hits: &mut Vec<(ModalTab, PaneArea)>,
    tab: ModalTab,
    span: Span<'static>,
) {
    let x = area.x.saturating_add(line.width() as u16);
    let width = (span.width() as u16).min(area.right().saturating_sub(x));
    if width > 0 && area.height > 0 {
        hits.push((
            tab,
            PaneArea {
                x,
                y: area.y,
                width,
                height: 1,
            },
        ));
    }
    line.push_span(span);
}
