use crate::app::model::app_state::AppState;
use crate::app::update::input::keymap::{HintSurface, KeyContext, settings_hints};
use crate::primitives::molecules::FooterHintBar;

pub(crate) fn settings_modal_hint_bar(state: &AppState, width: u16) -> FooterHintBar {
    let hints = settings_hints(HintSurface::Border, &KeyContext::from_state(state));
    let full = FooterHintBar::new(&hints);
    if full.width() <= width {
        return full;
    }

    let compact = hints
        .iter()
        .map(|hint| {
            let key = hint.key.split('/').next().unwrap_or(&hint.key);
            format!("{key} {}", hint.short)
        })
        .collect::<Vec<_>>()
        .join("  ");
    let compact = FooterHintBar::message(compact);
    if compact.width() <= width {
        compact
    } else {
        FooterHintBar::message("↵ OK  Tab Next  Esc Back")
    }
}
