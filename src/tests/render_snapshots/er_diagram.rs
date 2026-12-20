use super::*;
use harness::explorer_selected_state;

#[test]
fn er_waiting_progress() {
    let mut state = explorer_selected_state();

    let _ = state.er_preparation.start_waiting_run();
    state.er_preparation.begin_all_prefetch([
        "public.users".to_string(),
        "public.comments".to_string(),
        "public.posts".to_string(),
    ]);
    let _ = state.table_prefetch.begin(
        vec!["public.comments".to_string(), "public.posts".to_string()],
        true,
    );

    let output = default_footer(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn er_table_picker_modal() {
    let mut state = postgres_connected_state();

    state.modal.set_mode(InputMode::ErTablePicker);

    let output = default_screen(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn er_table_picker_filtered() {
    let mut state = postgres_connected_state();

    state.modal.set_mode(InputMode::ErTablePicker);
    state.ui.er_picker_mut().insert_filter_str("user");

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn er_table_picker_single_select() {
    let mut state = postgres_connected_state();

    state.modal.set_mode(InputMode::ErTablePicker);
    state
        .ui
        .replace_er_selected_tables(["public.users".to_string()]);

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn er_table_picker_multi_select() {
    let mut state = postgres_connected_state();

    state.modal.set_mode(InputMode::ErTablePicker);
    state
        .ui
        .replace_er_selected_tables(["public.users".to_string(), "public.posts".to_string()]);

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn er_table_picker_all_selected() {
    let mut state = postgres_connected_state();

    state.modal.set_mode(InputMode::ErTablePicker);
    state.ui.replace_er_selected_tables([
        "public.users".to_string(),
        "public.posts".to_string(),
        "public.comments".to_string(),
    ]);

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn mysql_er_table_picker_shows_table_names_without_database() {
    let mut state = super::harness::create_test_state();
    state.session.activate_connection(
        &sabiql_domain::ConnectionId::from_string("mysql-test"),
        "mysql",
        &endpoint::mysql(
            "mysql://user@localhost:3306/app?ssl-mode=PREFERRED",
            Some("app"),
        ),
    );
    state.session.mark_connected(std::sync::Arc::new(
        super::harness::fixtures::sample_metadata(),
    ));

    state.modal.set_mode(InputMode::ErTablePicker);

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn mysql_er_table_picker_single_select_shows_table_name_without_database() {
    let mut state = super::harness::create_test_state();
    state.session.activate_connection(
        &sabiql_domain::ConnectionId::from_string("mysql-test"),
        "mysql",
        &endpoint::mysql(
            "mysql://user@localhost:3306/app?ssl-mode=PREFERRED",
            Some("app"),
        ),
    );
    let mut metadata = super::harness::fixtures::sample_metadata();
    for table in &mut metadata.table_summaries {
        table.schema = "app".to_string();
    }
    state.session.mark_connected(std::sync::Arc::new(metadata));
    state.modal.set_mode(InputMode::ErTablePicker);
    state
        .ui
        .replace_er_selected_tables(["app.users".to_string()]);

    let output = default_modal(&mut state);

    insta::assert_snapshot!(output);
}
