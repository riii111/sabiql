use super::*;
use sabiql_app::model::app_state::AppState;
use sabiql_app::update::action::{Action, ScrollAmount, ScrollDirection, ScrollTarget};
use sabiql_app::update::reducer::reduce;

fn scroll_down(state: &mut AppState, steps: usize) {
    for _ in 0..steps {
        reduce(
            state,
            Action::Scroll {
                target: ScrollTarget::ExplainPlan,
                direction: ScrollDirection::Down,
                amount: ScrollAmount::Line,
            },
            test_instant(),
        );
    }
}

#[test]
fn plan_scroll_reaches_the_tail_below_a_wrapped_query_header() {
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    let plan = (0..50)
        .map(|i| format!("plan row {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    state.explain.set_plan(
        plan,
        DatabaseType::PostgreSQL,
        false,
        0,
        &"SELECT column ".repeat(8),
    );
    let mut terminal = create_test_terminal_sized(70, 30);
    render_modal_to_string(&mut terminal, &mut state);

    scroll_down(&mut state, 100);
    let bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(bottom.contains("plan row 49"), "{bottom}");
    assert!(bottom.contains("plan row 48"), "{bottom}");
    assert!(bottom.contains("EXPLAIN"), "{bottom}");
}

#[test]
fn plan_error_scroll_shows_the_end_of_a_wrapped_final_message() {
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state.explain.set_error(format!(
        "{}{} ERROR_END",
        "context row\n".repeat(40),
        "word ".repeat(180)
    ));
    let mut terminal = create_test_terminal_sized(50, 24);
    render_modal_to_string(&mut terminal, &mut state);

    scroll_down(&mut state, 150);
    let bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(bottom.contains("ERROR_END"), "{bottom}");
}

#[test]
fn a_long_query_leaves_a_plan_row_visible_in_a_small_terminal() {
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state.explain.set_plan(
        "first node\nfinal node".to_string(),
        DatabaseType::PostgreSQL,
        false,
        0,
        &format!(
            "SELECT * FROM events WHERE id IN ({})",
            (0..100)
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    );
    let mut terminal = create_test_terminal_sized(40, 18);
    let top = render_modal_to_string(&mut terminal, &mut state);
    assert!(top.contains("first node"), "{top}");
    scroll_down(&mut state, 1);
    let bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(bottom.contains("final node"), "{bottom}");
}
