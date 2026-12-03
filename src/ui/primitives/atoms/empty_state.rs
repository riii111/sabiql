use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Paragraph, Wrap};

pub(crate) fn render_empty_state(frame: &mut Frame, area: Rect, message: &str, style: Style) {
    if area.is_empty() {
        return;
    }

    let message = Paragraph::new(message)
        .style(style)
        .centered()
        .wrap(Wrap { trim: true });
    let height = message.line_count(area.width).min(usize::from(area.height)) as u16;
    let y = area.y + (area.height - height) / 2;
    frame.render_widget(message, Rect::new(area.x, y, area.width, height));
}
