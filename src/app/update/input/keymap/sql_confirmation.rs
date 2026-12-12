use std::sync::LazyLock;

use crate::ports::inbound::{Key, KeyCombo};
use crate::update::action::{Action, ScrollAmount, ScrollDirection, ScrollTarget};

use super::context::SqlConfirmation;
use super::model::{Binding, Row, hints};
use super::{Hint, HintSurface, KeyContext};

pub(super) static EXECUTE: LazyLock<Vec<Row>> = LazyLock::new(|| rows(false));
pub(super) static ANALYZE: LazyLock<Vec<Row>> = LazyLock::new(|| rows(true));

fn rows(analyze: bool) -> Vec<Row> {
    let (confirm, cancel) = if analyze {
        (Action::ExplainAnalyzeConfirm, Action::ExplainAnalyzeCancel)
    } else {
        (
            Action::SqlModalConfirmExecute,
            Action::SqlModalCancelConfirm,
        )
    };
    vec![
        Row::new(
            vec![Binding::action(confirm, &[KeyCombo::plain(Key::Char('y'))])],
            "Execute",
            "Execute the confirmed statement",
            &[
                HintSurface::Border,
                HintSurface::Current,
                HintSurface::Editing,
            ],
        ),
        Row::new(
            vec![Binding::any_modifiers(cancel, Key::Esc)],
            "Back",
            "Cancel and return to editor",
            &[
                HintSurface::Border,
                HintSurface::Current,
                HintSurface::Editing,
            ],
        ),
        Row::new(
            vec![
                Binding::no_ctrl_alt(
                    Action::Scroll {
                        target: ScrollTarget::SqlConfirmation,
                        direction: ScrollDirection::Down,
                        amount: ScrollAmount::Line,
                    },
                    Key::Down,
                ),
                Binding::no_ctrl_alt(
                    Action::Scroll {
                        target: ScrollTarget::SqlConfirmation,
                        direction: ScrollDirection::Up,
                        amount: ScrollAmount::Line,
                    },
                    Key::Up,
                ),
            ],
            "Scroll",
            "Scroll confirmation",
            &[
                HintSurface::Border,
                HintSurface::Current,
                HintSurface::Navigation,
            ],
        ),
    ]
}

pub(super) fn active_rows(context: &KeyContext) -> Option<&'static [Row]> {
    Some(match context.sql_confirmation? {
        SqlConfirmation::Execute => &EXECUTE,
        SqlConfirmation::Analyze => &ANALYZE,
    })
}

pub fn sql_confirmation_hints(surface: HintSurface, context: &KeyContext) -> Vec<Hint> {
    active_rows(context).map_or_else(Vec::new, |rows| hints(rows, context, surface))
}
