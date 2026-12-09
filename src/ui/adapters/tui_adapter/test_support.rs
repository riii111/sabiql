use super::{AppState, Instant, RenderOutput, RenderResult, TuiAdapter, TuiRunner};

/// Draws a real terminal frame and calls the probe before the cursor update.
pub fn probe_frame(
    tui: &mut TuiRunner,
    state: &AppState,
    now: Instant,
    probe: impl FnOnce(),
) -> RenderResult<RenderOutput> {
    TuiAdapter::new(tui).draw_frame(state, now, |tui, state, now| {
        let output = tui.draw_app(state, now)?;
        probe();
        Ok(output)
    })
}
