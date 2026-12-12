use super::*;
use crate::tests::harness::begin_sql_confirmation;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::style::Modifier;
use sabiql_app::model::app_state::AppState;
use sabiql_app::model::shared::settings::KeymapPreset;
use sabiql_app::model::shared::text_input::TextEdit;
use sabiql_app::model::sql_editor::modal::ConfirmationNotice;
use sabiql_app::policy::write::sql_risk::ConfirmationReason;
use sabiql_app::update::action::ScrollDirection;
use sabiql_app::update::input::keymap::KeyContext;
use sabiql_domain::query_history::{QueryHistoryEntry, QueryResultStatus};
use sabiql_domain::{
    ConnectionId, DatabaseDiagnostic, DiagnosticField, DiagnosticLevel, QueryResult,
    SqliteDiagnosticsSnapshot,
};

const POSTGRES_SEQ_SCAN_PLAN: &str =
    "Seq Scan on users  (cost=0.00..1000.00 rows=2550 width=36)\n  Filter: (id > 10)";
const POSTGRES_INDEX_SCAN_PLAN: &str = "Index Scan using idx_users_id on users  (cost=0.28..8.30 rows=1 width=36)\n  Index Cond: (id > 10)";
const POSTGRES_PLAN_QUERY: &str = "SELECT * FROM users WHERE id > 10";

#[test]
fn sql_batch_confirmation_shows_numbered_reason_and_one_copy_of_the_query() {
    use sabiql_app::update::action::Action;
    use sabiql_app::update::reducer::reduce;

    let mut state = postgres_connected_state();
    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT 1; DELETE FROM users".to_string());
    reduce(&mut state, Action::SqlModalSubmit, test_instant());
    let mut terminal = create_test_terminal();
    let output = render_modal_to_string(&mut terminal, &mut state);
    assert!(output.contains("Statement 2: No WHERE clause: all rows will be deleted."));
    assert_eq!(output.matches("SELECT 1; DELETE FROM users").count(), 1);
}

#[test]
fn empty_sql_editor_does_not_advertise_insert_during_key_sequence() {
    use sabiql_app::ports::inbound::{InputEvent, Key, KeyCombo};
    use sabiql_app::update::action::Action;
    use sabiql_app::update::input::handle_event;
    use sabiql_app::update::reducer::reduce;

    let mut state = postgres_connected_state();
    state.modal.set_mode(InputMode::SqlModal);
    let g = handle_event(InputEvent::Key(KeyCombo::plain(Key::Char('g'))), &state);
    assert!(matches!(g, Action::BeginKeySequence(_)));
    reduce(&mut state, g, test_instant());
    let mut terminal = create_test_terminal();
    let output = render_to_string(&mut terminal, &mut state);
    assert!(!output.contains("Press i"));
    assert!(!output.contains("i/A:Insert"));
    assert!(matches!(
        handle_event(InputEvent::Key(KeyCombo::plain(Key::Char('i'))), &state),
        Action::CancelKeySequence
    ));
}

fn baseline_sqlite_diagnostics_snapshot() -> SqliteDiagnosticsSnapshot {
    SqliteDiagnosticsSnapshot {
        db_file: DiagnosticField::ok("/tmp/app.db"),
        sqlite_version: DiagnosticField::ok("3.45.0"),
        feature_summary: DiagnosticField::ok(
            "FTS5: available\nFTS4: not available\nRTree: available\nJSON: available",
        ),
        foreign_keys: DiagnosticField::ok("on"),
        journal_mode: DiagnosticField::ok("wal"),
        query_only: DiagnosticField::ok("off"),
        busy_timeout: DiagnosticField::ok("5000"),
        database_list: DiagnosticField::ok("0: main @ /tmp/app.db"),
        quick_check: DiagnosticField::ok("ok"),
    }
}

#[test]
fn sql_modal_completion_popup_with_scroll() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT ".to_string());
    state.sql_modal.enter_editing();

    let candidates = vec![
        CompletionCandidate {
            text: "users".into(),
            kind: CompletionKind::Table,
            score: 100,
        },
        CompletionCandidate {
            text: "posts".into(),
            kind: CompletionKind::Table,
            score: 90,
        },
        CompletionCandidate {
            text: "comments".into(),
            kind: CompletionKind::Table,
            score: 80,
        },
        CompletionCandidate {
            text: "id".into(),
            kind: CompletionKind::Column,
            score: 70,
        },
        CompletionCandidate {
            text: "name".into(),
            kind: CompletionKind::Column,
            score: 60,
        },
        CompletionCandidate {
            text: "email".into(),
            kind: CompletionKind::Column,
            score: 50,
        },
        CompletionCandidate {
            text: "created_at".into(),
            kind: CompletionKind::Column,
            score: 40,
        },
        CompletionCandidate {
            text: "updated_at".into(),
            kind: CompletionKind::Column,
            score: 30,
        },
        CompletionCandidate {
            text: "COUNT".into(),
            kind: CompletionKind::Keyword,
            score: 20,
        },
        CompletionCandidate {
            text: "DISTINCT".into(),
            kind: CompletionKind::Keyword,
            score: 10,
        },
    ];
    state
        .sql_modal
        .apply_completion_update(&candidates, 7, true);
    for _ in 0..5 {
        state.sql_modal.completion_next();
    }

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_unknown_risk_acknowledge() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("DO $$ BEGIN DELETE FROM users; END $$".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::UnknownEffect,
            executes_analyze: false,
        },
        false,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_high_risk_without_target_acknowledge() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("DROP TABLE a, b".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::DropTable,
            executes_analyze: false,
        },
        false,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_non_atomic_transaction_acknowledge() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("PRAGMA foreign_keys = OFF; CREATE TABLE users(id INTEGER)".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::NonAtomic,
            executes_analyze: false,
        },
        false,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_analyze_unknown_risk_acknowledge() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::UnknownEffect,
            executes_analyze: false,
        },
        true,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_analyze_read_only_acknowledge() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT * FROM users".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::Analyze,
            executes_analyze: false,
        },
        true,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_ide_editing() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT 1".to_string());
    state.sql_modal.enter_editing();
    state.settings.load_keymap_preset(KeymapPreset::Ide);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_ide_normal() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.settings.load_keymap_preset(KeymapPreset::Ide);
    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT 1".to_string());
    state.sql_modal.enter_normal();

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_success_select() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT * FROM users".to_string());
    state.sql_modal.finish_adhoc_success(AdhocSuccessSnapshot {
        command_tag: None,
        row_count: 2,
        execution_time_ms: 15,
        mysql_diagnostics: Vec::new(),
    });
    state
        .query
        .set_current_result(Arc::new(QueryResult::success(
            "SELECT * FROM users".to_string(),
            vec!["id".to_string(), "name".to_string()],
            vec![
                vec!["1".to_string(), "Alice".to_string()],
                vec!["2".to_string(), "Bob".to_string()],
            ],
            15,
            QuerySource::Adhoc,
        )));

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_success_with_mysql_diagnostics() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("INSERT IGNORE INTO users (id) VALUES (1)".to_string());
    state.sql_modal.finish_adhoc_success(AdhocSuccessSnapshot {
        command_tag: Some(CommandTag::Insert(1)),
        row_count: 1,
        execution_time_ms: 15,
        mysql_diagnostics: vec![
            DatabaseDiagnostic {
                level: DiagnosticLevel::Warning,
                code: 1062,
                message: "Duplicate entry '1' for key 'users.PRIMARY'".to_string(),
            },
            DatabaseDiagnostic {
                level: DiagnosticLevel::Note,
                code: 1050,
                message: "Table 'users' already exists".to_string(),
            },
        ],
    });
    state.query.set_current_result(Arc::new(
        QueryResult::success(
            "INSERT IGNORE INTO users (id) VALUES (1)".to_string(),
            vec![],
            vec![],
            15,
            QuerySource::Adhoc,
        )
        .with_command_tag(CommandTag::Insert(1))
        .with_mysql_diagnostics(vec![DatabaseDiagnostic {
            level: DiagnosticLevel::Warning,
            code: 1062,
            message: "Duplicate entry '1' for key 'users.PRIMARY'".to_string(),
        }]),
    ));

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_success_dml_with_command_tag() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("DELETE FROM users WHERE id = 1".to_string());
    state.sql_modal.finish_adhoc_success(AdhocSuccessSnapshot {
        command_tag: Some(CommandTag::Delete(3)),
        row_count: 3,
        execution_time_ms: 12,
        mysql_diagnostics: Vec::new(),
    });
    // DML: row_count carries affected rows, not result rows (executor's command-tag path)
    state.query.set_current_result(Arc::new(
        QueryResult::success(
            "DELETE FROM users WHERE id = 1".to_string(),
            vec![],
            vec![],
            12,
            QuerySource::Adhoc,
        )
        .with_row_count(3)
        .with_command_tag(CommandTag::Delete(3)),
    ));

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_success_ddl_create_table() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("CREATE TABLE backup AS SELECT * FROM users".to_string());
    state.sql_modal.finish_adhoc_success(AdhocSuccessSnapshot {
        command_tag: Some(CommandTag::Create("TABLE".to_string())),
        row_count: 0,
        execution_time_ms: 45,
        mysql_diagnostics: Vec::new(),
    });
    state.query.set_current_result(Arc::new(
        QueryResult::success(
            "CREATE TABLE backup AS SELECT * FROM users".to_string(),
            vec![],
            vec![],
            45,
            QuerySource::Adhoc,
        )
        .with_command_tag(CommandTag::Create("TABLE".to_string())),
    ));

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_error_with_message() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("SELECT * FORM users".to_string());
    state.sql_modal.finish_adhoc_error(
        "ERROR:  syntax error at or near \"FORM\"\nLINE 1: SELECT * FORM users\n                 ^"
            .to_string(),
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_explain_analyze_shows_execution_and_write_effect() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();
    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .editor_mut_for_input()
        .set_content("EXPLAIN ANALYZE DELETE FROM users".to_string());
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::DeleteAllRows,
            executes_analyze: true,
        },
        false,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    assert_eq!(
        output
            .matches("EXPLAIN ANALYZE executes the statement.")
            .count(),
        1
    );
    assert!(output.contains("No WHERE clause: all rows will be deleted."));
}

#[test]
fn sql_modal_explain_options_describe_possible_execution() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();
    state.modal.set_mode(InputMode::SqlModal);
    begin_sql_confirmation(
        &mut state,
        ConfirmationNotice {
            reason: ConfirmationReason::AnalyzeConditional,
            executes_analyze: false,
        },
        false,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    assert!(output.contains("If ANALYZE is enabled, the statement executes and may change data."));
    assert!(!output.contains("all rows will be deleted"));
}

#[test]
fn help_overlay() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::Help);

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn help_overlay_filtered_current_result() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.focus_pane(FocusedPane::Result);
    state.result_interaction.activate_cell(0, 0);
    let origin = KeyContext::from_state(&state);
    state.ui.help_mut().open(origin);
    for ch in "copy".chars() {
        state
            .ui
            .help_mut()
            .apply_filter_edit(TextEdit::Insert(ch), None);
    }
    state.ui.help_mut().enter_filter_editing();
    state.modal.set_mode(InputMode::Help);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn help_overlay_long_key_rows() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::Help);
    state.ui.help_mut().set_scroll_offset(58);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn help_overlay_narrow_horizontal_scroll() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal_sized(50, 24);

    state.modal.set_mode(InputMode::Help);
    state.ui.set_terminal_width(50);
    state.ui.terminal_height = 24;
    state.ui.help_mut().set_scroll_offset(58);
    state.ui.help_mut().set_horizontal_offset(18);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn command_palette_overlay() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    harness::open_command_palette(&mut state);

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn settings_overlay() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.settings.open(state.ui.theme_id);
    state.modal.set_mode(InputMode::Settings);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn settings_overlay_keymap() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.settings.open(state.ui.theme_id);
    state.settings.switch_next_section();
    state.modal.set_mode(InputMode::Settings);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn settings_preview_follows_unsaved_icon_choice_in_both_layouts() {
    let mut state = postgres_connected_state();
    state.settings.open(state.ui.theme_id);
    state.settings.switch_previous_section();
    state.settings.select_next(); // Unicode -> ASCII
    state.modal.set_mode(InputMode::Settings);

    for width in [80, 40] {
        let mut terminal = create_test_terminal_sized(width, 24);
        let output = render_modal_to_string(&mut terminal, &mut state);
        assert!(output.contains("▸ ASCII"));
        assert!(output.contains("Unicode  saved"));
        assert!(output.contains("T orders"));
        assert!(output.contains("P id"));
        assert!(output.contains("C total"));
        if width == 40 {
            assert!(output.contains("Enter Apply  Tab Section  Esc Cancel"));
        }
    }
    let mut terminal = create_test_terminal_sized(48, 8);
    let output = render_modal_to_string(&mut terminal, &mut state);
    assert!(output.contains("▸ ASCII"));
    assert!(!output.contains("Schema preview"));
}

#[test]
fn er_failure_details_scroll_to_the_last_table() {
    use sabiql_app::model::shared::detail_view::ReadOnlyDetailState;
    use sabiql_app::update::action::{ScrollAmount, ScrollDirection};

    let mut state = postgres_connected_state();
    let names = (0..40)
        .map(|i| format!("public.failed_table_{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let content = format!("Close this view and press 'e' to retry.\n\nFailed tables:\n{names}");
    state.er_failure_previous_detail = Some(ReadOnlyDetailState::default());
    state.cell_detail =
        ReadOnlyDetailState::open(0, 0, "ER failures".into(), content.clone(), content);
    state.modal.push_mode(InputMode::CellDetail);
    let mut terminal = create_test_terminal_sized(60, 20);
    let first = render_to_string(&mut terminal, &mut state);
    assert!(first.contains("ER diagram failures"));
    assert!(first.contains("failed_table_00"));
    state
        .cell_detail
        .scroll(ScrollDirection::Down, ScrollAmount::ToEnd);
    let last = render_to_string(&mut terminal, &mut state);
    assert!(last.contains("failed_table_39"));
}

#[test]
fn table_picker_overlay() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::TablePicker);
    state.ui.table_picker_mut().insert_filter_str("user");

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn mysql_and_sqlite_table_pickers_show_unqualified_table_names() {
    insta::allow_duplicates! {
        for endpoint in [
            endpoint::mysql("localhost", Some("app")),
            endpoint::sqlite("/tmp/app.db"),
        ] {
            let mut state = create_test_state();
            state.session.activate_connection(&ConnectionId::new(), "local", &endpoint);
            state.session.mark_connected(Arc::new(fixtures::sample_metadata()));
            let mut terminal = create_test_terminal();

            state.modal.set_mode(InputMode::TablePicker);
            state.ui.table_picker_mut().insert_filter_str("user");

            let output = render_modal_to_string(&mut terminal, &mut state);
            insta::assert_snapshot!(output);
        }
    }
}

#[test]
fn command_line_input() {
    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::CommandLine);
    state.command_line_input.set_content("sql".to_string());

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn query_history_picker_with_entries() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::QueryHistoryPicker);
    state.query_history_picker.replace_entries(&[
        QueryHistoryEntry::new_with_database(
            "SELECT * FROM users WHERE id = 1".to_string(),
            "2026-03-13T10:00:00Z".to_string(),
            ConnectionId::from_string("test-conn"),
            None,
            QueryResultStatus::Success,
            None,
        ),
        QueryHistoryEntry::new_with_database(
            "INSERT INTO orders (user_id, total) VALUES (1, 100)".to_string(),
            "2026-03-13T11:00:00Z".to_string(),
            ConnectionId::from_string("test-conn"),
            None,
            QueryResultStatus::Success,
            Some(1),
        ),
        QueryHistoryEntry::new_with_database(
            "SELECT count(*) FROM users".to_string(),
            "2026-03-13T12:00:00Z".to_string(),
            ConnectionId::from_string("test-conn"),
            None,
            QueryResultStatus::Failed,
            None,
        ),
    ]);

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn query_history_picker_keeps_a_whole_emoji_before_the_ellipsis() {
    for filter in ["", "developer"] {
        let mut state = query_history_with_entries(&["👩‍💻 developer"]);
        // A 29-cell modal leaves three cells for the query in each list row.
        let mut terminal = create_test_terminal_sized(41, 24);

        state.query_history_picker.insert_filter_str(filter);

        let buffer = render_and_get_buffer_at(&mut terminal, &mut state, test_instant());

        let status = buffer
            .area
            .positions()
            .find(|&position| buffer[position].symbol() == "✓")
            .expect("history list status");
        let emoji = buffer[(status.x + 2, status.y)].symbol();
        let ellipsis = buffer[(status.x + 4, status.y)].symbol();
        assert_eq!(format!("{emoji}{ellipsis}"), "👩‍💻…", "filter {filter:?}");
    }
}

#[test]
fn query_history_picker_fits_sql_after_tabs_before_the_ellipsis() {
    let mut state = query_history_with_entries(&["SELECT \t\t42"]);
    let mut terminal = create_test_terminal_sized(52, 24);

    let output = render_to_string(&mut terminal, &mut state);

    assert!(output.contains("✓ SELECT 42…"), "{output}");
}

#[test]
fn scrolling_query_history_keeps_the_highlight_and_preview_on_the_same_entry() {
    let queries: Vec<_> = (0..20)
        .map(|i| format!("SELECT {i:02}\nFROM table_{i:02}"))
        .collect();
    let queries: Vec<_> = queries.iter().map(String::as_str).collect();
    let mut state = query_history_with_entries(&queries);
    let mut terminal = create_test_terminal();
    render_modal_to_string(&mut terminal, &mut state);
    for _ in 0..13 {
        state.query_history_picker.select_next();
    }

    let output = render_modal_to_string(&mut terminal, &mut state);
    let (list, preview) = output.split_once(" Preview ").unwrap();
    assert!(list.contains("▸ ✓ SELECT 06 FROM table_06"), "{list}");
    assert!(!list.contains("SELECT 19"), "{list}");
    assert!(preview.contains("SELECT 06"), "{preview}");
    assert!(preview.contains("FROM table_06"), "{preview}");
}

#[test]
fn query_history_picker_highlights_the_match_after_a_combining_accent() {
    let mut state = query_history_with_entries(&["SELECT 'a\n\u{301}b', foo", "SELECT foo"]);
    let mut terminal = create_test_terminal();
    state.query_history_picker.insert_filter_str("foo");

    let buffer = render_and_get_buffer_at(&mut terminal, &mut state, test_instant());

    let row = buffer
        .area
        .rows()
        .find(|row| {
            let text: String = row
                .positions()
                .map(|position| buffer[position].symbol())
                .collect();
            text.contains("SELECT 'a")
        })
        .expect("history list row");
    let highlighted: String = row
        .positions()
        .map(|position| &buffer[position])
        .filter(|cell| cell.modifier.contains(Modifier::BOLD))
        .map(Cell::symbol)
        .collect();
    assert_eq!(highlighted, "foo");
}

fn query_history_with_entries(queries: &[&str]) -> AppState {
    let entries: Vec<_> = queries
        .iter()
        .map(|query| {
            QueryHistoryEntry::new_with_database(
                query.to_string(),
                "2026-03-13T10:00:00Z".to_string(),
                ConnectionId::from_string("test-conn"),
                None,
                QueryResultStatus::Success,
                None,
            )
        })
        .collect();
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::QueryHistoryPicker);
    state.query_history_picker.replace_entries(&entries);
    state
}

#[test]
fn query_history_picker_empty() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::QueryHistoryPicker);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn query_history_picker_filter_mode() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::QueryHistoryPicker);
    state.query_history_picker.replace_entries(&[
        QueryHistoryEntry::new_with_database(
            "SELECT * FROM users".to_string(),
            "2026-03-13T10:00:00Z".to_string(),
            ConnectionId::from_string("test-conn"),
            None,
            QueryResultStatus::Success,
            None,
        ),
        QueryHistoryEntry::new_with_database(
            "SELECT * FROM orders".to_string(),
            "2026-03-13T11:00:00Z".to_string(),
            ConnectionId::from_string("test-conn"),
            None,
            QueryResultStatus::Success,
            None,
        ),
    ]);
    state.query_history_picker.insert_filter_str("user");

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_plan_tab_placeholder() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_plan_tab_with_plan_text() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state.explain.set_plan(
        "Seq Scan on users  (cost=0.00..35.50 rows=2550 width=36)\n  Filter: (id > 10)".to_string(),
        DatabaseType::PostgreSQL,
        false,
        42,
        POSTGRES_PLAN_QUERY,
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn scrolled_explain_plan_fills_the_last_row_above_the_status_bar() {
    use sabiql_app::update::action::{Action, ScrollAmount, ScrollDirection, ScrollTarget};
    use sabiql_app::update::reducer::reduce;

    let mut state = create_test_state();
    let mut terminal = create_test_terminal();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    let plan = (0..100)
        .map(|i| format!("plan row {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    state.explain.set_plan(
        plan,
        DatabaseType::PostgreSQL,
        false,
        0,
        POSTGRES_PLAN_QUERY,
    );

    reduce(
        &mut state,
        Action::Scroll {
            target: ScrollTarget::ExplainPlan,
            direction: ScrollDirection::Down,
            amount: ScrollAmount::Line,
        },
        test_instant(),
    );
    let output = render_modal_to_string(&mut terminal, &mut state);
    let body: Vec<_> = output
        .lines()
        .skip_while(|line| !line.contains("plan row"))
        .take_while(|line| !line.contains("────"))
        .collect();
    assert!(!body.is_empty());
    for (i, line) in body.iter().enumerate() {
        assert!(line.contains(&format!("plan row {:02}", i + 1)), "{line}");
    }
}

#[test]
fn sql_modal_plan_tab_with_error() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state
        .explain
        .set_error("ERROR: relation \"nonexistent\" does not exist".to_string());

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_compare_tab_empty() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Compare);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_compare_tab_right_only() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.explain.set_plan(
        "Seq Scan on users  (cost=0.00..10.20 rows=10 width=3273)\n  Filter: email_verified"
            .to_string(),
        DatabaseType::PostgreSQL,
        false,
        40,
        "SELECT * FROM users WHERE email_verified",
    );
    // Only right slot populated (first EXPLAIN), no left yet
    state.sql_modal.set_active_tab(SqlModalTab::Compare);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_compare_tab_with_verdict() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    // First EXPLAIN with high cost
    state.explain.set_plan(
        POSTGRES_SEQ_SCAN_PLAN.to_string(),
        DatabaseType::PostgreSQL,
        false,
        100,
        POSTGRES_PLAN_QUERY,
    );
    // Second EXPLAIN with low cost (Improved) — auto-advances first to left
    state.explain.set_plan(
        POSTGRES_INDEX_SCAN_PLAN.to_string(),
        DatabaseType::PostgreSQL,
        false,
        5,
        POSTGRES_PLAN_QUERY,
    );
    state.sql_modal.set_active_tab(SqlModalTab::Compare);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_compare_tab_unavailable() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    // First EXPLAIN with unparseable text
    state.explain.set_plan(
        "CREATE TABLE foo (id int)".to_string(),
        DatabaseType::PostgreSQL,
        false,
        0,
        "CREATE TABLE foo",
    );
    // Second EXPLAIN with also unparseable text — auto-advances first to left
    state.explain.set_plan(
        "ALTER TABLE foo ADD COLUMN bar text".to_string(),
        DatabaseType::PostgreSQL,
        false,
        0,
        "ALTER TABLE foo",
    );
    state.sql_modal.set_active_tab(SqlModalTab::Compare);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sql_modal_compare_tab_narrow_stacked() {
    let mut state = create_test_state();
    let backend = TestBackend::new(50, 24);
    let mut terminal = Terminal::new(backend).unwrap();

    state.modal.set_mode(InputMode::SqlModal);
    // First EXPLAIN
    state.explain.set_plan(
        POSTGRES_SEQ_SCAN_PLAN.to_string(),
        DatabaseType::PostgreSQL,
        false,
        100,
        POSTGRES_PLAN_QUERY,
    );
    // Second EXPLAIN — auto-advances first to left
    state.explain.set_plan(
        POSTGRES_INDEX_SCAN_PLAN.to_string(),
        DatabaseType::PostgreSQL,
        false,
        5,
        POSTGRES_PLAN_QUERY,
    );
    state.sql_modal.set_active_tab(SqlModalTab::Compare);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn stacked_comparison_scrolls_to_the_last_row_of_the_latest_plan() {
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Compare);
    for name in ["previous", "latest"] {
        let plan = (0..50)
            .map(|n| format!("{name} {n:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        state.explain.set_plan(
            plan,
            DatabaseType::PostgreSQL,
            false,
            0,
            POSTGRES_PLAN_QUERY,
        );
    }
    let mut terminal = create_test_terminal_sized(50, 24);
    render_modal_to_string(&mut terminal, &mut state);
    for _ in 0..150 {
        scroll_compare(&mut state, ScrollDirection::Down);
    }
    let bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(bottom.contains("latest 49"), "{bottom}");
    scroll_compare(&mut state, ScrollDirection::Up);
    let above_bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(
        above_bottom.contains("latest 48") && !above_bottom.contains("latest 49"),
        "{above_bottom}"
    );

    let mut wide = create_test_terminal_sized(130, 24);
    let resized = render_modal_to_string(&mut wide, &mut state);
    assert!(
        resized.contains("previous 49") && resized.contains("latest 49"),
        "{resized}"
    );
    scroll_compare(&mut state, ScrollDirection::Up);
    let above_bottom = render_modal_to_string(&mut wide, &mut state);
    assert!(
        above_bottom.contains("latest 48") && !above_bottom.contains("latest 49"),
        "{above_bottom}"
    );
}

#[test]
fn stacked_comparison_reaches_the_end_of_each_wrapped_line() {
    let mut state = create_test_state();
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Compare);
    let words = "word ".repeat(120);
    let plan = format!("{words}MIDDLE_END\n{words}LAST_TOKEN");
    state.explain.set_plan(
        plan,
        DatabaseType::PostgreSQL,
        false,
        0,
        POSTGRES_PLAN_QUERY,
    );
    let mut terminal = create_test_terminal_sized(50, 24);
    render_modal_to_string(&mut terminal, &mut state);
    let mut saw_middle_end = false;
    for _ in 0..100 {
        scroll_compare(&mut state, ScrollDirection::Down);
        let screen = render_modal_to_string(&mut terminal, &mut state);
        saw_middle_end |= screen.contains("MIDDLE_END");
        if screen.contains("LAST_TOKEN") {
            break;
        }
    }
    assert!(saw_middle_end, "skipped the end of the first wrapped line");
    let bottom = render_modal_to_string(&mut terminal, &mut state);
    assert!(bottom.contains("LAST_TOKEN"), "{bottom}");
}

fn scroll_compare(state: &mut AppState, direction: ScrollDirection) {
    use sabiql_app::update::action::{Action, ScrollAmount, ScrollTarget};
    use sabiql_app::update::reducer::reduce;

    reduce(
        state,
        Action::Scroll {
            target: ScrollTarget::ExplainCompare,
            direction,
            amount: ScrollAmount::Line,
        },
        test_instant(),
    );
}

#[test]
fn sql_modal_normal_initial() {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    // Normal mode is the default — empty editor with placeholder

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

fn sqlite_connected_state() -> AppState {
    let mut state = create_test_state();
    state.session.activate_connection(
        &ConnectionId::new(),
        "local",
        &endpoint::sqlite("sqlite:///tmp/app.db"),
    );
    state
        .session
        .mark_connected(Arc::new(fixtures::sample_metadata()));
    state
}

#[test]
fn sqlite_sql_modal_omits_compare_tab() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_sql_modal_plan_tab_labels_query_plan() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state.explain.set_plan(
        "SEARCH users USING INDEX idx_users_name\n  - SCAN orders".to_string(),
        DatabaseType::SQLite,
        false,
        42,
        "DELETE FROM users WHERE name = 'alice'",
    );

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

fn render_plan_tab(database_type: DatabaseType, dsn: &str, plan: &str, is_analyze: bool) -> String {
    let mut state = create_test_state();
    let mut terminal = create_test_terminal();
    state.session.activate_connection(
        &ConnectionId::from_string("plan-test"),
        "app",
        &endpoint::for_engine(database_type, dsn),
    );
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.set_active_tab(SqlModalTab::Plan);
    state.explain.set_plan(
        plan.to_string(),
        database_type,
        is_analyze,
        42,
        "SELECT * FROM users",
    );

    render_to_string(&mut terminal, &mut state)
}

const MYSQL_ANALYZE_PLAN: &str =
    "-> Table scan on users  (cost=1.25 rows=2.5) (actual time=0.010..0.500 rows=95 loops=2)";
const POSTGRES_ANALYZE_PLAN: &str = "Seq Scan on users  (cost=0.00..35.50 rows=2550 width=36) (actual time=0.010..0.500 rows=95 loops=2)";

#[test]
fn mysql_sql_modal_plan_tab_shows_actual_metrics_for_analyze() {
    let output = render_plan_tab(
        DatabaseType::MySQL,
        "mysql://user@localhost:3306/app?ssl-mode=PREFERRED",
        MYSQL_ANALYZE_PLAN,
        true,
    );

    assert!(output.contains("EXPLAIN ANALYZE (0.04s)"));
    assert!(output.contains("Actual: time=0.010..0.500 ms rows=95 loops=2"));
}

#[test]
fn mysql_sql_modal_plan_tab_omits_actual_metrics_without_analyze() {
    let output = render_plan_tab(
        DatabaseType::MySQL,
        "mysql://user@localhost:3306/app?ssl-mode=PREFERRED",
        MYSQL_ANALYZE_PLAN,
        false,
    );

    assert!(output.contains("EXPLAIN (0.04s)"));
    assert!(!output.contains("Actual:"));
}

#[test]
fn postgres_sql_modal_plan_tab_omits_actual_metrics_for_analyze() {
    let output = render_plan_tab(
        DatabaseType::PostgreSQL,
        "postgres://localhost:5432/app",
        POSTGRES_ANALYZE_PLAN,
        true,
    );

    assert!(output.contains("EXPLAIN ANALYZE (0.04s)"));
    assert!(!output.contains("Actual:"));
}

#[test]
fn sqlite_diagnostics_overlay_loading() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    state.sqlite_diagnostics.begin_core_fetch();
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_diagnostics_overlay_loaded() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    let run_id = state.sqlite_diagnostics.begin_core_fetch();
    state
        .sqlite_diagnostics
        .set_core_loaded(run_id, baseline_sqlite_diagnostics_snapshot());
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_diagnostics_overlay_partial_failure() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    let run_id = state.sqlite_diagnostics.begin_core_fetch();
    let mut snapshot = baseline_sqlite_diagnostics_snapshot();
    snapshot.feature_summary = DiagnosticField::Unavailable;
    snapshot.foreign_keys = DiagnosticField::err("timeout");
    snapshot.journal_mode = DiagnosticField::ok("delete");
    snapshot.query_only = DiagnosticField::ok("on");
    snapshot.quick_check = DiagnosticField::ok("row 1 missing from index idx_users");
    state.sqlite_diagnostics.set_core_loaded(run_id, snapshot);
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_diagnostics_overlay_quick_check_pending() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    let run_id = state.sqlite_diagnostics.begin_core_fetch();
    state
        .sqlite_diagnostics
        .set_core_loaded(run_id, baseline_sqlite_diagnostics_snapshot());
    state.sqlite_diagnostics.begin_quick_check();
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_diagnostics_overlay_quick_check_not_run() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal();

    let run_id = state.sqlite_diagnostics.begin_core_fetch();
    let mut snapshot = baseline_sqlite_diagnostics_snapshot();
    snapshot.quick_check = DiagnosticField::Pending;
    state.sqlite_diagnostics.set_core_loaded(run_id, snapshot);
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn sqlite_diagnostics_overlay_wrapped_scroll() {
    let mut state = sqlite_connected_state();
    let mut terminal = create_test_terminal_sized(50, 24);

    let run_id = state.sqlite_diagnostics.begin_core_fetch();
    let mut snapshot = baseline_sqlite_diagnostics_snapshot();
    snapshot.db_file = DiagnosticField::ok(
        "/tmp/very/long/database/path/that/will/wrap/in/a/narrow/viewport/app.db",
    );
    state.sqlite_diagnostics.set_core_loaded(run_id, snapshot);
    state.sqlite_diagnostics.set_scroll_offset(8);
    state.modal.set_mode(InputMode::SqliteDiagnostics);

    let output = render_modal_to_string(&mut terminal, &mut state);

    insta::assert_snapshot!(output);
}

#[test]
fn modal_tab_clicks_follow_visible_labels_and_preserve_sql_drafts() {
    use sabiql_app::model::shared::settings::SettingsSection;
    use sabiql_app::ports::inbound::{InputEvent, MouseInput, MouseKind};
    use sabiql_app::update::input::handle_event;
    use sabiql_app::update::reducer::reduce;

    let mut state = postgres_connected_state();
    let mut terminal = create_test_terminal();
    let mut click = |state: &mut AppState, label: &str| {
        let screen = render_to_string(&mut terminal, state);
        let (row, prefix) = screen
            .lines()
            .enumerate()
            .find_map(|(i, line)| line.split_once(label).map(|(prefix, _)| (i, prefix)))
            .expect("visible tab label");
        let event = InputEvent::Mouse(MouseInput {
            kind: MouseKind::LeftClick,
            column: prefix.chars().count() as u16,
            row: row as u16,
        });
        let action = handle_event(event, state);
        reduce(state, action, test_instant());
    };

    state.modal.set_mode(InputMode::Settings);
    click(&mut state, "Icons");
    assert_eq!(state.settings.section(), SettingsSection::Icons);
    state.modal.set_mode(InputMode::SqlModal);
    state.sql_modal.load_query_for_editing("SELECT 42".into());
    click(&mut state, "[Compare]");
    assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Compare);
    click(&mut state, "[SQL]");
    assert!(render_to_string(&mut create_test_terminal(), &mut state).contains("SELECT 42"));

    use sabiql_app::model::shared::key_sequence::{KeySequenceState, Prefix};
    state.ui.key_sequence = KeySequenceState::WaitingSecondKey(Prefix::G);
    click(&mut state, "[Plan]");
    assert_eq!(state.ui.key_sequence, KeySequenceState::Idle);

    begin_sql_confirmation(&mut state, ConfirmationNotice::default(), true);
    click(&mut state, "[SQL]");
    assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
}

#[test]
fn sql_completion_in_a_short_terminal_leaves_the_tab_strip_visible() {
    let mut state = postgres_connected_state();
    state.modal.set_mode(InputMode::SqlModal);
    state
        .sql_modal
        .load_query_for_editing("select * from tes".into());
    let candidates: Vec<_> = (0..12)
        .map(|i| CompletionCandidate {
            text: format!("test{i:02}"),
            kind: CompletionKind::Table,
            score: 100,
        })
        .collect();
    state
        .sql_modal
        .apply_completion_update(&candidates, 17, true);
    for _ in 0..9 {
        state.sql_modal.completion_next();
    }
    let mut terminal = create_test_terminal_sized(64, 12);
    let screen = render_to_string(&mut terminal, &mut state);
    assert!(screen.contains("[SQL] [Plan] [Compare]"));
    assert!(screen.contains("test09"));
}

#[test]
fn sql_confirmation_scrolls_to_end_of_long_wrapped_query() {
    use sabiql_app::ports::inbound::{InputEvent, Key, KeyCombo};
    use sabiql_app::update::input::handle_event;
    use sabiql_app::update::reducer::reduce;

    for (analyze, sqlite) in [(false, false), (true, false), (false, true)] {
        let mut state = postgres_connected_state();
        if sqlite {
            state.session.activate_connection(
                &ConnectionId::new(),
                "sqlite",
                &endpoint::sqlite("sqlite:///tmp/test.db"),
            );
        }
        let mut terminal = create_test_terminal_sized(64, 20);
        state.modal.set_mode(InputMode::SqlModal);
        state.sql_modal.editor_mut_for_input().set_content(format!(
            "SELECT '{}' AS value\n-- END_MARKER",
            "x".repeat(2_000)
        ));
        begin_sql_confirmation(&mut state, ConfirmationNotice::default(), analyze);
        let initial = render_modal_to_string(&mut terminal, &mut state);
        assert!(!initial.contains("END_MARKER"));
        for _ in 0..300 {
            let action = handle_event(InputEvent::Key(KeyCombo::plain(Key::Down)), &state);
            reduce(&mut state, action, test_instant());
        }
        let end = render_modal_to_string(&mut terminal, &mut state);
        assert!(end.contains("END_MARKER"));
        let old_offset = state.explain.confirm_scroll_offset();
        let action = handle_event(InputEvent::Key(KeyCombo::plain(Key::Up)), &state);
        reduce(&mut state, action, test_instant());
        assert_eq!(state.explain.confirm_scroll_offset(), old_offset - 1);
    }
}
