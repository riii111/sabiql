use std::time::Instant;

use crossterm::cursor::SetCursorStyle;
use crossterm::execute;

use crate::app::model::app_state::AppState;
use crate::app::model::shared::help::HelpMode;
use crate::app::model::shared::input_mode::InputMode;
use crate::app::model::sql_editor::modal::SqlModalStatus;
use crate::app::ports::outbound::renderer::{RenderOutput, RenderResult, Renderer};
use crate::tui::TuiRunner;

pub struct TuiAdapter<'a> {
    tui: &'a mut TuiRunner,
    last_cursor_insert: Option<bool>,
}

impl<'a> TuiAdapter<'a> {
    pub fn new(tui: &'a mut TuiRunner) -> Self {
        Self {
            tui,
            last_cursor_insert: None,
        }
    }

    fn draw_frame(
        &mut self,
        state: &AppState,
        now: Instant,
        draw_app: impl FnOnce(&mut TuiRunner, &AppState, Instant) -> std::io::Result<RenderOutput>,
    ) -> RenderResult<RenderOutput> {
        // OSC 52 writes must stay outside the complete terminal frame.
        let _output_lock = std::io::stdout().lock();
        let output = draw_app(self.tui, state, now)?;
        let uses_insert = uses_insert_cursor(state);
        if self.last_cursor_insert != Some(uses_insert) {
            execute!(
                std::io::stdout(),
                if uses_insert {
                    SetCursorStyle::SteadyBar
                } else {
                    SetCursorStyle::SteadyBlock
                }
            )?;
            self.last_cursor_insert = Some(uses_insert);
        }
        Ok(output)
    }
}

impl Renderer for TuiAdapter<'_> {
    fn draw(&mut self, state: &AppState, now: Instant) -> RenderResult<RenderOutput> {
        self.draw_frame(state, now, TuiRunner::draw_app)
    }
}

#[cfg(feature = "test-support")]
#[path = "tui_adapter/test_support.rs"]
pub mod test_support;

fn uses_insert_cursor(state: &AppState) -> bool {
    match state.input_mode() {
        InputMode::JsonEdit => true,
        InputMode::JsonDetail => state.json_detail.search().is_active(),
        InputMode::CellDetail => state.cell_detail.search().is_active(),
        InputMode::Help => matches!(state.ui.help().mode(), HelpMode::EditingFilter),
        InputMode::SqlModal => matches!(state.sql_modal.status(), SqlModalStatus::Editing),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_filter_uses_insert_cursor() {
        let mut state = AppState::new("test".to_string());
        state.modal.set_mode(InputMode::Help);

        assert!(!uses_insert_cursor(&state));

        state.ui.help_mut().enter_filter_editing();

        assert!(uses_insert_cursor(&state));
    }
}
