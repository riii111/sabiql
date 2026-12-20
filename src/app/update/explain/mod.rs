pub(in crate::update) mod analyze;
mod helpers;
pub(in crate::update) mod output;
pub(in crate::update) mod request;
pub(in crate::update) mod scroll;
pub(in crate::update) mod tabs;

#[cfg(test)]
mod tests {
    use crate::cmd::effect::Effect;
    use crate::domain::DatabaseType;
    use crate::model::app_state::AppState;
    use crate::model::browse::query_execution::PostDeleteRowSelection;
    use crate::model::shared::input_mode::InputMode;
    use crate::model::sql_editor::modal::{
        Confirmation, ConfirmationNotice, SqlModalStatus, SqlModalTab,
    };
    use crate::policy::write::sql_risk::ConfirmationReason;
    use crate::ports::outbound::AccessMode;
    use crate::test_support::{begin_sql_confirmation, endpoint};
    use crate::update::action::ScrollAmount::Line;
    use crate::update::action::ScrollDirection::{Down, Up};
    use crate::update::action::{Action, ScrollDirection, ScrollTarget};
    use crate::update::reducer::{reduce, route};
    use crate::update::test_fixtures::{
        self, TestActions, scroll_action, sql_modal_state, sql_modal_with_query,
    };
    use std::time::Instant;

    fn activate_postgres_connection(state: &mut AppState) {
        test_fixtures::activate_postgres_connection(state, "dsn://test");
    }

    fn activate_sqlite_connection(state: &mut AppState) {
        test_fixtures::activate_sqlite_connection(state, "sqlite:///tmp/app.db");
    }

    mod explain_request {
        use super::*;

        #[test]
        fn empty_query_is_noop() {
            let mut state = sql_modal_with_query("  ");
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
        }

        #[test]
        fn no_dsn_is_noop() {
            let mut state = sql_modal_with_query("SELECT 1");

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
        }

        #[test]
        fn running_is_noop() {
            let mut state = sql_modal_with_query("SELECT 1");
            activate_postgres_connection(&mut state);
            state.sql_modal.begin_adhoc_running();

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
        }

        #[test]
        fn disconnected_session_sets_error_without_effects() {
            let mut state = sql_modal_with_query("SELECT 1");

            let effects = state.reduce_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert!(state.explain.error().is_none());
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
        }

        #[test]
        fn sqlite_connection_emits_execute_explain_query_plan_effect() {
            let mut state = sql_modal_with_query("SELECT 1");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    query,
                    is_analyze: false,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if query == "EXPLAIN QUERY PLAN SELECT 1"
            ));
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
        }

        #[test]
        fn sqlite_dml_emits_execute_explain_query_plan_effect_without_confirmation() {
            let mut state = sql_modal_with_query("DELETE FROM users");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    query,
                    is_analyze: false,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if query == "EXPLAIN QUERY PLAN DELETE FROM users"
            ));
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(!matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(_)
            ));
        }

        #[test]
        fn mysql_select_emits_tree_explain_effect_and_enables_compare() {
            let mut state = sql_modal_with_query("SELECT 1");
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainRequest);

            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    endpoint,
                    query,
                    is_analyze: false,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if endpoint.engine() == DatabaseType::MySQL
                    && query == "EXPLAIN FORMAT=TREE SELECT 1"
            ));
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(
                state
                    .session
                    .active_engine_feature_profile()
                    .supports_explain_analyze()
            );
            assert!(
                state
                    .session
                    .active_engine_feature_profile()
                    .supports_plan_comparison()
            );
        }

        #[rstest::rstest]
        #[case::update("UPDATE users SET active = TRUE")]
        #[case::replace("REPLACE INTO users (id, active) VALUES (1, TRUE)")]
        #[case::locking_read("SELECT * FROM users FOR UPDATE")]
        fn mysql_emits_read_only_tree_explain_without_running_the_statement(#[case] sql: &str) {
            let mut state = sql_modal_with_query(sql);
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainRequest);

            assert!(matches!(
                effects.as_slice(),
                [Effect::ExecuteExplain {
                    endpoint,
                    query,
                    is_analyze: false,
                    access_mode: AccessMode::ReadOnly,
                    ..
                }] if endpoint.engine() == DatabaseType::MySQL
                    && query == &format!("EXPLAIN FORMAT=TREE {sql}")
            ));
        }

        #[rstest::rstest]
        #[case::ddl(
            "CREATE TABLE users(id INT)",
            "MySQL EXPLAIN supports SELECT, TABLE, INSERT, REPLACE, UPDATE, or DELETE statements"
        )]
        #[case::client_command(
            "\\C /tmp/other.sock",
            "MySQL EXPLAIN does not support MySQL client commands"
        )]
        #[case::multiple_statements(
            "SELECT 1; SELECT 2",
            "MySQL EXPLAIN does not support multiple statements"
        )]
        #[case::unclosed_quote(
            "SELECT 'unterminated",
            "MySQL EXPLAIN requires one valid statement"
        )]
        fn rejected_mysql_explain_shows_reason_on_plan_tab(
            #[case] sql: &str,
            #[case] message: &str,
        ) {
            let mut state = sql_modal_with_query(sql);
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(state.explain.error(), Some(message));
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
        }

        #[test]
        fn sqlite_multiple_statements_sets_error_on_plan_tab() {
            let mut state = sql_modal_with_query("SELECT 1; SELECT 2");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some("EXPLAIN does not support multiple statements")
            );
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
        }

        #[test]
        fn sqlite_trailing_comment_fragment_reports_query_plan_boundary() {
            let mut state = sql_modal_with_query("SELECT 1; -- note");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some(
                    "EXPLAIN QUERY PLAN supports SELECT, INSERT, UPDATE, DELETE, or REPLACE statements"
                )
            );
        }

        #[test]
        fn sqlite_ddl_sets_query_plan_error_on_plan_tab() {
            let mut state = sql_modal_with_query("CREATE TABLE users(id INTEGER)");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some(
                    "EXPLAIN QUERY PLAN supports SELECT, INSERT, UPDATE, DELETE, or REPLACE statements"
                )
            );
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
        }

        #[test]
        fn sqlite_explain_prefixed_query_sets_prefix_specific_error() {
            let mut state = sql_modal_with_query("EXPLAIN SELECT 1");
            activate_sqlite_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some(
                    "EXPLAIN QUERY PLAN is added automatically; enter a supported query without EXPLAIN"
                )
            );
        }

        #[test]
        fn sqlite_explain_analyze_request_stops_before_confirmation() {
            let mut state = sql_modal_with_query("DELETE FROM users");
            activate_sqlite_connection(&mut state);

            let effects = state.reduce_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert!(state.explain.error().is_none());
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
            assert!(!matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(_)
            ));
        }

        #[test]
        fn multi_statement_sets_error_and_switches_to_plan_tab() {
            let mut state = sql_modal_with_query("SELECT 1; DELETE FROM users");
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some("EXPLAIN does not support multiple statements")
            );
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
        }

        #[test]
        fn starts_query_timer() {
            let mut state = sql_modal_with_query("SELECT 1");
            activate_postgres_connection(&mut state);

            state.route_now(Action::ExplainRequest);

            assert!(state.query.is_running());
            assert!(state.query.start_time().is_some());
        }

        #[test]
        fn delete_success_then_explain_then_preview_completion_clears_selection() {
            let mut state = test_fixtures::state_after_delete_success();
            state.modal.set_mode(InputMode::SqlModal);
            state.sql_modal.editor.set_content("SELECT 1".to_string());
            let now = Instant::now();

            let effects = reduce(&mut state, Action::ExplainRequest, now);

            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    query,
                    is_analyze: false,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if query == "EXPLAIN SELECT 1"
            ));
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert_eq!(
                state.query.post_delete_row_selection(),
                PostDeleteRowSelection::Keep
            );
            test_fixtures::complete_table_preview(&mut state, now);
            assert!(state.result_interaction.selection().row().is_none());
            assert!(state.result_interaction.selection().cell().is_none());
        }
    }

    mod explain_analyze_request {
        use super::*;

        #[test]
        fn empty_query_is_noop() {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
        }

        #[test]
        fn multi_statement_sets_error_and_switches_to_plan_tab() {
            let mut state = sql_modal_with_query("SELECT 1; DELETE FROM users");
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some("EXPLAIN ANALYZE does not support multiple statements")
            );
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(state.confirm_dialog.intent().is_none());
        }

        #[test]
        fn disconnected_session_sets_error_without_effects() {
            let mut state = sql_modal_with_query("SELECT 1");

            let effects = state.reduce_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert!(state.explain.error().is_none());
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
        }

        #[test]
        fn select_executes_immediately_without_confirm() {
            let mut state = sql_modal_with_query("SELECT 1");
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    is_analyze: true,
                    ..
                }
            ));
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
        }

        #[test]
        fn mysql_select_requires_execution_confirmation() {
            let mut state = sql_modal_with_query("SELECT 1");
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert!(matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(Confirmation { query, notice: ConfirmationNotice { reason: ConfirmationReason::Analyze, .. }, .. }) if query == "SELECT 1"
            ));

            let effects = state.route_now(Action::ExplainAnalyzeConfirm);

            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    endpoint,
                    query,
                    is_analyze: true,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if endpoint.engine() == DatabaseType::MySQL
                    && query == "EXPLAIN ANALYZE FORMAT=TREE SELECT 1"
            ));
        }

        #[test]
        fn mysql_table_requires_execution_confirmation() {
            let mut state = sql_modal_with_query("TABLE items");
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert!(matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(Confirmation { query, notice: ConfirmationNotice { reason: ConfirmationReason::Analyze, .. }, .. }) if query == "TABLE items"
            ));
        }

        #[test]
        fn mysql_write_analyze_is_rejected_before_confirmation() {
            let mut state = sql_modal_with_query("UPDATE items SET value = 1");
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert_eq!(
                state.explain.error(),
                Some(
                    "MySQL EXPLAIN ANALYZE only supports side-effect-free SELECT or TABLE statements"
                )
            );
            assert!(!matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(_)
            ));
        }

        #[test]
        fn unsupported_statement_shows_risk_acknowledge() {
            let mut state = sql_modal_state();
            state.sql_modal.editor.set_content(
                "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE".to_string(),
            );
            activate_postgres_connection(&mut state);

            state.route_now(Action::ExplainAnalyzeRequest);

            assert!(matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(Confirmation {
                    notice: ConfirmationNotice {
                        reason: ConfirmationReason::UnknownEffect,
                        ..
                    },
                    ..
                })
            ));
        }

        #[rstest::rstest]
        #[case::insert("INSERT INTO users VALUES (1)")]
        #[case::filtered_update("UPDATE users SET name='x' WHERE id=1")]
        #[case::filtered_delete("DELETE FROM users WHERE id=1")]
        fn postgres_executes_filtered_writes_and_inserts_in_analyze(#[case] sql: &str) {
            let mut state = sql_modal_with_query(sql);
            activate_postgres_connection(&mut state);

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    is_analyze: true,
                    ..
                }
            ));
        }

        #[rstest::rstest]
        #[case::unfiltered_delete("DELETE FROM users")]
        #[case::drop("DROP TABLE users")]
        #[case::truncate("TRUNCATE users")]
        fn postgres_confirms_destructive_analyze_requests(#[case] sql: &str) {
            let mut state = sql_modal_with_query(sql);
            activate_postgres_connection(&mut state);

            state.route_now(Action::ExplainAnalyzeRequest);

            assert!(matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(_)
            ));
        }
    }

    mod read_only_analyze {
        use super::*;

        #[test]
        fn read_only_blocks_dml_analyze() {
            let mut state = sql_modal_with_query("DELETE FROM users WHERE id=1");
            activate_postgres_connection(&mut state);
            state.session.enable_read_only();

            state.route_now(Action::ExplainAnalyzeRequest);

            assert!(state.explain.error().is_some());
            assert!(state.explain.error().unwrap().contains("Read-only"));
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(state.confirm_dialog.intent().is_none());
        }

        #[test]
        fn read_only_allows_select_analyze() {
            let mut state = sql_modal_with_query("SELECT * FROM users");
            activate_postgres_connection(&mut state);
            state.session.enable_read_only();

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(state.explain.error().is_none());
            assert_eq!(effects.len(), 1);
            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    is_analyze: true,
                    ..
                }
            ));
        }

        #[test]
        fn mysql_read_only_confirms_select_analyze_with_read_only_access_mode() {
            let mut state = sql_modal_with_query("SELECT 1");
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");
            state.session.enable_read_only();

            let effects = state.route_now(Action::ExplainAnalyzeRequest);

            assert!(effects.is_empty());
            assert!(matches!(
                state.sql_modal.status(),
                SqlModalStatus::ConfirmingAnalyze(Confirmation {
                    notice: ConfirmationNotice {
                        reason: ConfirmationReason::Analyze,
                        ..
                    },
                    ..
                })
            ));

            let effects = state.route_now(Action::ExplainAnalyzeConfirm);

            assert!(matches!(
                &effects[0],
                Effect::ExecuteExplain {
                    query,
                    is_analyze: true,
                    access_mode: AccessMode::ReadOnly,
                    ..
                } if query == "EXPLAIN ANALYZE FORMAT=TREE SELECT 1"
            ));
        }

        #[test]
        fn read_only_blocks_insert_analyze() {
            let mut state = sql_modal_with_query("INSERT INTO users VALUES (1)");
            activate_postgres_connection(&mut state);
            state.session.enable_read_only();

            state.route_now(Action::ExplainAnalyzeRequest);

            assert!(state.explain.error().unwrap().contains("Read-only"));
        }
    }

    mod analyze_confirm_cancel {
        use super::*;

        #[test]
        fn confirm_executes_once_and_cancel_preserves_the_query() {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            state
                .sql_modal
                .editor
                .set_content("DELETE FROM users".into());
            state.route_now(Action::ExplainAnalyzeRequest);
            let effects = state.route_now(Action::ExplainAnalyzeConfirm);
            assert!(matches!(
                effects.as_slice(),
                [Effect::ExecuteExplain {
                    is_analyze: true,
                    ..
                }]
            ));
            assert!(state.route_now(Action::ExplainAnalyzeConfirm).is_empty());

            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            state
                .sql_modal
                .editor
                .set_content("DELETE FROM users".into());
            state.route_now(Action::ExplainAnalyzeRequest);
            state.route_now(Action::ExplainAnalyzeCancel);
            assert_eq!(state.sql_modal.editor.content(), "DELETE FROM users");
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Sql);
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Normal);
        }

        #[test]
        fn changed_query_or_connection_invalidates_confirmation() {
            for change_connection in [false, true] {
                let mut state = sql_modal_state();
                activate_postgres_connection(&mut state);
                state
                    .sql_modal
                    .editor
                    .set_content("DELETE FROM users".into());
                state.route_now(Action::ExplainAnalyzeRequest);
                if change_connection {
                    activate_postgres_connection(&mut state);
                } else {
                    state
                        .sql_modal
                        .editor
                        .set_content("DELETE FROM orders".into());
                }
                assert!(state.route_now(Action::ExplainAnalyzeConfirm).is_empty());
                assert_eq!(*state.sql_modal.status(), SqlModalStatus::Normal);
            }
        }
    }

    mod explain_completed {
        use super::*;
        use crate::update::action::ExplainPlan;

        #[test]
        fn sets_plan_and_switches_to_plan_tab() {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            let _ = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            let database_generation = state.session.database_generation();

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id: 1,
                is_analyze: false,
                outcome: Ok(ExplainPlan {
                    database_type: DatabaseType::PostgreSQL,
                    query: "SELECT 1".to_string(),
                    plan_text: "Seq Scan".to_string(),
                    execution_time_ms: 42,
                }),
            });

            assert_eq!(state.explain.plan_text(), Some("Seq Scan"));
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Normal);
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(!state.query.is_running());
        }

        #[test]
        fn mysql_completion_uses_tree_parser() {
            let mut state = sql_modal_state();
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");
            let _ = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            let database_generation = state.session.database_generation();

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id: 1,
                is_analyze: false,
                outcome: Ok(ExplainPlan {
                    database_type: DatabaseType::MySQL,
                    query: "SELECT 1".to_string(),
                    plan_text: "-> Table scan on users  (cost=1.25 rows=2.5)".to_string(),
                    execution_time_ms: 42,
                }),
            });

            let plan = state.explain.right().expect("MySQL plan").plan.clone();
            assert_eq!(plan.total_cost, Some(1.25));
            assert_eq!(plan.estimated_rows, Some(2.5));
            assert_eq!(
                plan.raw_text,
                "-> Table scan on users  (cost=1.25 rows=2.5)"
            );
        }

        #[test]
        fn stale_run_does_not_replace_plan() {
            let mut state = sql_modal_state();
            test_fixtures::activate_postgres_connection(&mut state, "dsn://current");
            let stale_run_id = state.query.begin_running(Instant::now());
            let _current_run_id = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            let database_generation = state.session.database_generation();
            state.explain.set_plan(
                "Original".to_string(),
                DatabaseType::PostgreSQL,
                false,
                10,
                "SELECT old",
            );

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id: stale_run_id,
                is_analyze: false,
                outcome: Ok(ExplainPlan {
                    database_type: DatabaseType::PostgreSQL,
                    query: "SELECT stale".to_string(),
                    plan_text: "Stale".to_string(),
                    execution_time_ms: 42,
                }),
            });

            assert_eq!(state.explain.plan_text(), Some("Original"));
            assert_eq!(state.explain.plan_query_snippet(), Some("SELECT old"));
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
        }

        #[test]
        fn mismatched_database_generation_does_not_replace_plan() {
            let mut state = sql_modal_state();
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");
            let database_generation = state.session.database_generation();
            let run_id = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            state.explain.set_plan(
                "original".to_string(),
                DatabaseType::MySQL,
                false,
                10,
                "SELECT old",
            );

            let id = state.session.active_connection_id().cloned().unwrap();
            let name = state.session.active_connection_name().unwrap().to_string();
            state.session.activate_connection(
                &id,
                &name,
                &endpoint::mysql("mysql://test", Some("analytics")),
            );

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id,
                is_analyze: false,
                outcome: Ok(ExplainPlan {
                    database_type: DatabaseType::MySQL,
                    query: "SELECT stale".to_string(),
                    plan_text: "stale".to_string(),
                    execution_time_ms: 42,
                }),
            });

            assert_eq!(state.explain.plan_text(), Some("original"));
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
        }
    }

    mod explain_failed {
        use super::*;
        use crate::ports::outbound::DbOperationError;

        #[test]
        fn sets_error_and_switches_to_plan_tab() {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            let _ = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            let database_generation = state.session.database_generation();

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id: 1,
                is_analyze: false,
                outcome: Err(DbOperationError::QueryFailed("syntax error".to_string())),
            });

            assert_eq!(
                state.explain.error(),
                Some("Query failed: syntax error. Review the database error details and SQL.")
            );
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Normal);
            assert_eq!(state.sql_modal.active_tab(), SqlModalTab::Plan);
            assert!(!state.query.is_running());
        }

        #[test]
        fn stale_run_does_not_replace_plan_with_error() {
            let mut state = sql_modal_state();
            test_fixtures::activate_postgres_connection(&mut state, "dsn://current");
            let stale_run_id = state.query.begin_running(Instant::now());
            let _current_run_id = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();
            let database_generation = state.session.database_generation();
            state.explain.set_plan(
                "Original".to_string(),
                DatabaseType::PostgreSQL,
                false,
                10,
                "SELECT old",
            );

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id: stale_run_id,
                is_analyze: false,
                outcome: Err(DbOperationError::QueryFailed("syntax error".to_string())),
            });

            assert_eq!(state.explain.plan_text(), Some("Original"));
            assert_eq!(state.explain.error(), None);
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
        }

        #[test]
        fn mismatched_database_generation_does_not_replace_plan_with_error() {
            let mut state = sql_modal_state();
            test_fixtures::activate_mysql_connection(&mut state, "mysql://test");
            state.explain.set_plan(
                "original plan".to_string(),
                DatabaseType::MySQL,
                false,
                10,
                "SELECT old",
            );
            state.explain.set_plan(
                "latest plan".to_string(),
                DatabaseType::MySQL,
                false,
                20,
                "SELECT latest",
            );
            let left_query = state.explain.left().unwrap().full_query.clone();
            let right_query = state.explain.right().unwrap().full_query.clone();
            let database_generation = state.session.database_generation();
            let run_id = state.query.begin_running(Instant::now());
            state.sql_modal.begin_adhoc_running();

            let id = state.session.active_connection_id().cloned().unwrap();
            let name = state.session.active_connection_name().unwrap().to_string();
            state.session.activate_connection(
                &id,
                &name,
                &endpoint::mysql("mysql://test", Some("analytics")),
            );

            state.route_now(Action::ExplainCompleted {
                database_generation,
                run_id,
                is_analyze: false,
                outcome: Err(DbOperationError::QueryFailed("stale error".to_string())),
            });

            assert_eq!(state.explain.plan_text(), Some("latest plan"));
            assert_eq!(state.explain.error(), None);
            assert_eq!(state.explain.left().unwrap().full_query, left_query);
            assert_eq!(state.explain.right().unwrap().full_query, right_query);
            assert_eq!(*state.sql_modal.status(), SqlModalStatus::Running);
        }
    }

    mod compare_workflow {
        use super::*;
        use crate::update::action::ExplainPlan;

        #[test]
        fn sqlite_connection_rejects_compare_edit_query_with_error() {
            let mut state = sql_modal_state();
            state.explain.set_plan(
                "stale plan".to_string(),
                DatabaseType::PostgreSQL,
                false,
                1,
                "SELECT stale",
            );
            state
                .sql_modal
                .editor
                .set_content("SELECT current".to_string());
            state.sql_modal.set_active_tab(SqlModalTab::Compare);

            activate_sqlite_connection(&mut state);
            let editor_before = state.sql_modal.editor.content().to_string();
            let status_before = state.sql_modal.status().clone();
            let active_tab_before = state.sql_modal.active_tab();

            assert_eq!(
                state.explain.right().map(|slot| slot.full_query.as_str()),
                Some("SELECT stale")
            );
            state.reduce_now(Action::CompareEditQuery);

            assert_eq!(state.sql_modal.editor.content(), editor_before);
            assert_eq!(state.sql_modal.status(), &status_before);
            assert_eq!(state.sql_modal.active_tab(), active_tab_before);
            assert!(state.messages.last_error.is_none());
        }

        #[test]
        fn two_explains_auto_advance_returns_comparable_slots() {
            let mut state = sql_modal_with_query("SELECT 1");
            activate_postgres_connection(&mut state);
            let now = Instant::now();
            let database_generation = state.session.database_generation();

            // Step 1: First EXPLAIN
            route(&mut state, Action::ExplainRequest, now);
            route(
                &mut state,
                Action::ExplainCompleted {
                    database_generation,
                    run_id: 1,
                    is_analyze: false,
                    outcome: Ok(ExplainPlan {
                        database_type: DatabaseType::PostgreSQL,
                        query: "SELECT 1".to_string(),
                        plan_text: "Seq Scan  (cost=0.00..100.00 rows=10 width=32)".to_string(),
                        execution_time_ms: 42,
                    }),
                },
                now,
            );
            assert!(state.explain.right.is_some());
            assert!(state.explain.left.is_none());

            // Step 2: Second EXPLAIN — auto-advance moves right→left
            state.sql_modal.editor.set_content("SELECT 2".to_string());
            route(&mut state, Action::ExplainRequest, now);
            let database_generation = state.session.database_generation();
            route(
                &mut state,
                Action::ExplainCompleted {
                    database_generation,
                    run_id: 2,
                    is_analyze: false,
                    outcome: Ok(ExplainPlan {
                        database_type: DatabaseType::PostgreSQL,
                        query: "SELECT 2".to_string(),
                        plan_text: "Index Scan  (cost=0.00..5.00 rows=1 width=32)".to_string(),
                        execution_time_ms: 5,
                    }),
                },
                now,
            );

            assert!(state.explain.left.is_some());
            assert!(state.explain.right.is_some());
            assert_eq!(
                state.explain.left.as_ref().unwrap().plan.total_cost,
                Some(100.0)
            );
            assert_eq!(
                state.explain.right.as_ref().unwrap().plan.total_cost,
                Some(5.0)
            );
        }
    }

    mod scroll {
        use super::*;
        use crate::model::explain_context::ExplainLineLayout;
        use crate::model::shared::render_output::{
            ExplainLayout, ExplainViewport, OverlayLayout, RenderOutput,
        };

        #[test]
        fn analyze_confirmation_scroll_moves_the_query_preview() {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            state.ui.terminal_height = 24;
            let query = format!(
                "{}UPDATE users SET active = false",
                "-- comment\n".repeat(30)
            );
            state.sql_modal.editor.set_content(query);
            begin_sql_confirmation(&mut state, ConfirmationNotice::default(), true);

            for (direction, expected_offset) in
                [(ScrollDirection::Down, 1), (ScrollDirection::Up, 0)]
            {
                let effects = state.reduce_now(scroll_action(
                    ScrollTarget::SqlConfirmation,
                    direction,
                    Line,
                ));

                assert_eq!(state.explain.confirm_scroll_offset(), expected_offset);
                assert!(effects.is_empty());
            }
        }

        #[test]
        fn plan_scroll_up_saturates_at_zero() {
            let mut state = sql_modal_state();
            state.explain.scroll_offset.set(0);

            state.route_now(scroll_action(ScrollTarget::ExplainPlan, Up, Line));

            assert_eq!(state.explain.scroll_offset(), 0);
        }

        #[test]
        fn plan_scroll_down_increments() {
            let mut state = sql_modal_state();
            state.ui.terminal_height = 24;
            let long_plan = (0..20)
                .map(|i| format!("line{i}"))
                .collect::<Vec<_>>()
                .join("\n");
            state
                .explain
                .set_plan(long_plan, DatabaseType::PostgreSQL, false, 0, "Q1");

            state.route_now(scroll_action(ScrollTarget::ExplainPlan, Down, Line));

            assert_eq!(state.explain.scroll_offset(), 1);
        }

        #[test]
        fn plan_scroll_down_clamps_at_the_rendered_maximum() {
            let mut state = sql_modal_state();
            state.ui.terminal_height = 24;
            let long_plan = (0..20)
                .map(|i| format!("line{i}"))
                .collect::<Vec<_>>()
                .join("\n");
            state
                .explain
                .set_plan(long_plan, DatabaseType::PostgreSQL, false, 0, "Q1");
            let max = 18;
            state.apply_render_output(RenderOutput {
                overlays: OverlayLayout {
                    explain_layout: Some(ExplainLayout::Plan(ExplainViewport {
                        layout: ExplainLineLayout::new(40, [max + 10]),
                        max_scroll: max,
                    })),
                    ..OverlayLayout::default()
                },
                ..RenderOutput::default()
            });
            state.explain.scroll_offset.set(max);

            state.route_now(scroll_action(ScrollTarget::ExplainPlan, Down, Line));

            assert_eq!(state.explain.scroll_offset(), max);
        }

        #[test]
        fn compare_plan_scroll_up_saturates_at_zero() {
            let mut state = sql_modal_state();
            state.explain.compare_scroll_offset.set(0);

            state.route_now(scroll_action(ScrollTarget::ExplainCompare, Up, Line));

            assert_eq!(state.explain.compare_scroll_offset(), 0);
        }

        #[test]
        fn compare_scroll_down_stops_at_max() {
            let mut state = sql_modal_state();
            state.ui.terminal_height = 24;
            let long_plan = (0..20)
                .map(|i| format!("  ->  Node{i}  (cost=0.00..{i}.00 rows=1 width=32)"))
                .collect::<Vec<_>>()
                .join("\n");
            state
                .explain
                .set_plan(long_plan.clone(), DatabaseType::PostgreSQL, false, 0, "Q1");
            state
                .explain
                .set_plan(long_plan, DatabaseType::PostgreSQL, false, 0, "Q2");

            let max = state.explain.compare_max_scroll(state.ui.terminal_height);

            // Scroll to max
            for step in 1..=max + 5 {
                state.route_now(scroll_action(ScrollTarget::ExplainCompare, Down, Line));
                assert_eq!(state.explain.compare_scroll_offset(), step.min(max));
            }

            // k should immediately scroll back
            state.route_now(scroll_action(ScrollTarget::ExplainCompare, Up, Line));
            assert_eq!(state.explain.compare_scroll_offset(), max.saturating_sub(1));
        }

        #[test]
        fn right_only_plan_scroll_down_increments() {
            let mut state = sql_modal_state();
            state.ui.terminal_height = 24;
            let long_plan = (0..20)
                .map(|i| format!("  ->  Node{i}  (cost=0.00..{i}.00 rows=1 width=32)"))
                .collect::<Vec<_>>()
                .join("\n");
            state
                .explain
                .set_plan(long_plan, DatabaseType::PostgreSQL, false, 0, "Q1");

            state.route_now(scroll_action(ScrollTarget::ExplainCompare, Down, Line));

            assert_eq!(state.explain.compare_scroll_offset(), 1);
        }

        #[test]
        fn compare_scroll_down_clamps_without_content() {
            let mut state = sql_modal_state();

            state.route_now(scroll_action(ScrollTarget::ExplainCompare, Down, Line));

            assert_eq!(state.explain.compare_scroll_offset(), 0);
        }
    }

    mod tab_switch {
        use super::*;
        use Action::{SqlModalNextTab, SqlModalPrevTab};
        use SqlModalTab::{Compare, Plan, Sql};
        use rstest::rstest;

        #[rstest]
        #[case::next_from_sql(Sql, SqlModalNextTab, Plan)]
        #[case::next_from_plan(Plan, SqlModalNextTab, Compare)]
        #[case::next_from_compare(Compare, SqlModalNextTab, Sql)]
        #[case::prev_from_sql(Sql, SqlModalPrevTab, Compare)]
        #[case::prev_from_compare(Compare, SqlModalPrevTab, Plan)]
        #[case::prev_from_plan(Plan, SqlModalPrevTab, Sql)]
        fn postgres_cycles_through_all_tabs(
            #[case] start: SqlModalTab,
            #[case] action: Action,
            #[case] expected: SqlModalTab,
        ) {
            let mut state = sql_modal_state();
            activate_postgres_connection(&mut state);
            state.sql_modal.set_active_tab(start);

            state.route_now(action);

            assert_eq!(state.sql_modal.active_tab(), expected);
        }

        #[rstest]
        #[case::next_from_sql(Sql, SqlModalNextTab, Plan)]
        #[case::next_from_plan(Plan, SqlModalNextTab, Sql)]
        #[case::prev_from_sql(Sql, SqlModalPrevTab, Plan)]
        #[case::prev_from_plan(Plan, SqlModalPrevTab, Sql)]
        fn sqlite_cycles_between_sql_and_plan(
            #[case] start: SqlModalTab,
            #[case] action: Action,
            #[case] expected: SqlModalTab,
        ) {
            let mut state = sql_modal_state();
            activate_sqlite_connection(&mut state);
            state.sql_modal.set_active_tab(start);

            state.route_now(action);

            assert_eq!(state.sql_modal.active_tab(), expected);
        }

        #[rstest]
        #[case::next_from_sql(Sql, SqlModalNextTab, Sql)]
        #[case::next_from_plan(Plan, SqlModalNextTab, Sql)]
        #[case::prev_from_sql(Sql, SqlModalPrevTab, Sql)]
        #[case::prev_from_compare(Compare, SqlModalPrevTab, Sql)]
        fn unsupported_explain_returns_to_sql(
            #[case] start: SqlModalTab,
            #[case] action: Action,
            #[case] expected: SqlModalTab,
        ) {
            let mut state = sql_modal_state();
            state.sql_modal.set_active_tab(start);

            state.route_now(action);

            assert_eq!(state.sql_modal.active_tab(), expected);
        }
    }
}
