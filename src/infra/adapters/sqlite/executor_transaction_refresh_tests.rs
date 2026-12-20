use super::*;

mod command_tags {
    use super::*;

    #[tokio::test]
    async fn values_result_does_not_get_select_command_tag() {
        let db = TestDatabase::new("");

        let result = db.read_only("VALUES (1)").await.unwrap();

        assert_eq!(test_support::display_row(&result, 0), vec!["1".to_string()]);
        assert_eq!(result.command_tag, None);
    }

    #[tokio::test]
    async fn dml_returns_affected_rows_command_tag() {
        let db = TestDatabase::new(
            r"
            CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b');
            ",
        );

        let result = db
            .read_write("UPDATE users SET name = 'x' WHERE id = 1")
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Update(1)));
    }

    #[tokio::test]
    async fn replace_into_returns_insert_refresh_tag() {
        let db = TestDatabase::one_user();

        let result = db
            .read_write("REPLACE INTO users(id, name) VALUES (1, 'z')")
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Insert(1)));
    }

    #[tokio::test]
    async fn dml_with_following_select_uses_trailing_changes_result() {
        let db = TestDatabase::one_user();

        let result = db
            .read_write("UPDATE users SET name = 'x' WHERE id = 1; SELECT 42")
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Update(1)));
    }

    #[tokio::test]
    async fn dml_with_following_select_preserves_result_set_and_refresh_tag() {
        let db = TestDatabase::one_user();

        let result = db
            .read_write("UPDATE users SET name = 'x' WHERE id = 1; SELECT name FROM users")
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["name"]);
        assert_eq!(test_support::display_row(&result, 0), vec!["x".to_string()]);
        assert_eq!(result.command_tag, Some(CommandTag::Update(1)));
    }

    #[tokio::test]
    async fn multi_dml_uses_last_effective_refresh_tag() {
        let db = TestDatabase::one_user();

        let result = db
            .read_write(
                "INSERT INTO users(id, name) VALUES (2, 'b'), (3, 'c');
                     UPDATE users SET name = 'z' WHERE id IN (1, 2);
                     DELETE FROM users WHERE id = 3",
            )
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Delete(1)));
    }

    #[tokio::test]
    async fn ddl_wins_over_later_dml_for_refresh_tag() {
        let db = TestDatabase::new("");

        let result = db
            .read_write(
                "CREATE TABLE users(id INTEGER PRIMARY KEY);
                     INSERT INTO users(id) VALUES (1)",
            )
            .await
            .unwrap();

        assert_eq!(
            result.command_tag,
            Some(CommandTag::Create("TABLE".to_string()))
        );
        assert_eq!(result.row_count(), 0);
    }
}

mod transaction_execution {
    use super::*;

    mod automatic_transactions {
        use super::*;

        #[tokio::test]
        async fn ddl_and_dml_still_roll_back_as_one_auto_transaction() {
            let db = TestDatabase::new("");

            let result = db
                .read_write(
                    "CREATE TABLE users(id INTEGER PRIMARY KEY);\
                     INSERT INTO users(id) VALUES (1);\
                     INSERT INTO missing(id) VALUES (2)",
                )
                .await;

            assert!(matches!(result, Err(DbOperationError::ObjectMissing(_))));
            let tables = db
                .read_only("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'users'")
                .await
                .unwrap();
            assert_eq!(tables.data_row_count(), 0);
        }

        #[tokio::test]
        async fn persistent_pragma_writes_roll_back_when_a_later_statement_fails() {
            for (write, read) in [
                ("PRAGMA user_version = 42", "PRAGMA user_version"),
                (
                    "PRAGMA \"main\".\"user_version\" = 42",
                    "PRAGMA user_version",
                ),
                ("PRAGMA [main].[application_id](7)", "PRAGMA application_id"),
            ] {
                let db = TestDatabase::new("");

                let result = db
                    .read_write(&format!("{write}; SELECT * FROM missing_table"))
                    .await;

                assert!(
                    matches!(result, Err(DbOperationError::ObjectMissing(_))),
                    "{write}"
                );
                let value = db.read_only(read).await.unwrap();
                assert_eq!(
                    test_support::display_row(&value, 0),
                    vec!["0".to_string()],
                    "{write}"
                );
            }
        }

        #[tokio::test]
        async fn vacuum_is_rejected_in_safe_mode() {
            let db = TestDatabase::new("");

            let result = db.read_write("VACUUM").await;

            // VACUUM internally attaches a temporary database, so safe mode reports ATTACH.
            assert!(matches!(
                result,
                Err(DbOperationError::QueryFailed(details))
                    if details.contains("cannot run ATTACH in safe mode")
            ));
        }

        #[tokio::test]
        async fn journal_mode_change_in_mixed_sql_runs_outside_auto_transaction() {
            let db = TestDatabase::new("");

            db.read_write(
                "PRAGMA journal_mode = WAL;\
                     CREATE TABLE users(id INTEGER PRIMARY KEY);\
                     INSERT INTO users(id) VALUES (1)",
            )
            .await
            .unwrap();
            let rows = db.read_only("SELECT id FROM users").await.unwrap();

            assert_eq!(test_support::display_row(&rows, 0), vec!["1".to_string()]);
        }

        #[tokio::test]
        async fn foreign_keys_change_in_mixed_sql_is_not_a_transaction_noop() {
            let db = TestDatabase::new("");

            let result = db
                .read_write(
                    "PRAGMA foreign_keys = ON;
                     CREATE TABLE parent(id INTEGER PRIMARY KEY);
                     PRAGMA foreign_keys",
                )
                .await
                .unwrap();

            assert_eq!(test_support::display_row(&result, 0), vec!["1".to_string()]);
        }
    }

    mod savepoint_rollbacks {
        use super::*;

        #[tokio::test]
        async fn rollback_is_visible_before_the_session_ends() {
            let db = TestDatabase::empty_users();
            let result = db
                .read_write(
                    "BEGIN; INSERT INTO users(id) VALUES (1); ROLLBACK; SELECT count(*) FROM users",
                )
                .await
                .unwrap();

            assert_eq!(test_support::display_row(&result, 0), ["0"]);
        }

        #[tokio::test]
        async fn rolled_back_dml_returns_rollback_tag() {
            let db = TestDatabase::empty_users();

            let result = db
                .read_write("BEGIN; INSERT INTO users(id) VALUES (1); ROLLBACK")
                .await
                .unwrap();
            let rows = db.read_only("SELECT id FROM users").await.unwrap();

            assert_eq!(result.command_tag, Some(CommandTag::Rollback));
            assert_eq!(rows.data_row_count(), 0);
        }

        #[tokio::test]
        async fn full_rollback_inside_savepoint_discards_outer_dml() {
            let db = TestDatabase::empty_users();

            let result = db
                .read_write(
                    "BEGIN;
                     INSERT INTO users(id) VALUES (1);
                     SAVEPOINT sp;
                     INSERT INTO users(id) VALUES (2);
                     ROLLBACK",
                )
                .await
                .unwrap();
            let rows = db.read_only("SELECT id FROM users").await.unwrap();

            assert_eq!(result.command_tag, Some(CommandTag::Rollback));
            assert_eq!(rows.data_row_count(), 0);
        }

        #[rstest::rstest]
        #[case::inner_write(
            "BEGIN;
                     INSERT INTO users(id) VALUES (1);
                     SAVEPOINT sp;
                     INSERT INTO users(id) VALUES (2);
                     ROLLBACK TO sp;
                     COMMIT",
            "1"
        )]
        #[case::repeated_rollback(
            "BEGIN;
                     INSERT INTO users(id) VALUES (1);
                     SAVEPOINT sp;
                     INSERT INTO users(id) VALUES (2);
                     ROLLBACK TO sp;
                     INSERT INTO users(id) VALUES (3);
                     ROLLBACK TO sp;
                     COMMIT",
            "1"
        )]
        #[case::named_outer_frame(
            "BEGIN;
                     INSERT INTO users(id) VALUES (1);
                     SAVEPOINT outer_sp;
                     INSERT INTO users(id) VALUES (2);
                     SAVEPOINT inner_sp;
                     INSERT INTO users(id) VALUES (3);
                     ROLLBACK TO outer_sp;
                     COMMIT",
            "1"
        )]
        #[case::top_level_savepoint(
            "SAVEPOINT sp;
                     INSERT INTO users(id) VALUES (1);
                     INSERT INTO users(id) VALUES (2);
                     ROLLBACK TO sp;
                     INSERT INTO users(id) VALUES (3);
                     RELEASE sp",
            "3"
        )]
        #[tokio::test]
        async fn rollback_to_preserves_the_surviving_insert_and_its_tag(
            #[case] sql: &str,
            #[case] expected_id: &str,
        ) {
            let db = TestDatabase::empty_users();

            let result = db.read_write(sql).await.unwrap();
            let rows = db.read_only("SELECT id FROM users").await.unwrap();

            assert_eq!(result.command_tag, Some(CommandTag::Insert(1)));
            assert_eq!(
                test_support::display_row(&rows, 0),
                vec![expected_id.to_string()]
            );
        }

        #[tokio::test]
        async fn top_level_savepoint_multi_write_rolls_back_when_later_statement_fails() {
            let db = TestDatabase::empty_users();

            let result = db.read_write("SAVEPOINT sp; INSERT INTO users(id) VALUES (1); INSERT INTO missing(id) VALUES (2)")
            .await;

            assert!(matches!(result, Err(DbOperationError::ObjectMissing(_))));
            let rows = db.read_only("SELECT id FROM users").await.unwrap();
            assert_eq!(rows.data_row_count(), 0);
        }

        #[tokio::test]
        async fn top_level_savepoint_without_release_does_not_persist_on_success() {
            let db = TestDatabase::empty_users();

            let result = db.read_write("SAVEPOINT sp; INSERT INTO users(id) VALUES (1); INSERT INTO users(id) VALUES (2)")
            .await
            .unwrap();
            let rows = db.read_only("SELECT id FROM users").await.unwrap();

            assert_eq!(result.command_tag, Some(CommandTag::Rollback));
            assert_eq!(rows.data_row_count(), 0);
        }
    }

    mod multi_statement_atomicity {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case::plain_dml("INSERT INTO users(id) VALUES (1); INSERT INTO missing(id) VALUES (2)")]
        #[case::with_dml(
            "WITH payload(id) AS (VALUES (1)) INSERT INTO users(id) SELECT id FROM payload; INSERT INTO missing(id) VALUES (2)"
        )]
        #[case::returning_dml(
            "INSERT INTO users(id) VALUES (1) RETURNING id; INSERT INTO missing(id) VALUES (2)"
        )]
        #[case::select_then_dml(
            "SELECT 1 AS marker; INSERT INTO users(id) VALUES (1); INSERT INTO missing(id) VALUES (2)"
        )]
        #[tokio::test]
        async fn multi_statement_rolls_back_when_later_statement_fails(#[case] query: &str) {
            let (_dir, dsn) =
                test_support::make_sqlite_db("CREATE TABLE users(id INTEGER PRIMARY KEY);");
            let adapter = SqliteAdapter::new();

            let result = adapter
                .execute_adhoc(&dsn, query, AccessMode::ReadWrite)
                .await;

            assert!(
                matches!(result, Err(DbOperationError::ObjectMissing(_))),
                "{query}"
            );
            let rows = adapter
                .execute_adhoc(&dsn, "SELECT id FROM users", AccessMode::ReadOnly)
                .await
                .unwrap();
            assert_eq!(rows.data_row_count(), 0, "{query}");
        }
    }
}

mod returning_results {
    use super::*;

    #[tokio::test]
    async fn dml_returning_preserves_returned_rows() {
        let db = TestDatabase::new("CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);");

        let result = db
            .read_write("INSERT INTO users(name) VALUES ('a') RETURNING id, name")
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["id", "name"]);
        assert_eq!(
            test_support::display_row(&result, 0),
            vec!["1".to_string(), "a".to_string()]
        );
        assert_eq!(result.command_tag, Some(CommandTag::Insert(1)));
    }

    #[tokio::test]
    async fn dml_returning_preserves_empty_suffix_column() {
        let db = TestDatabase::new("CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);");

        let result = db
            .read_write("INSERT INTO users(name) VALUES ('a') RETURNING id AS value_empty")
            .await
            .unwrap();

        assert_eq!(result.columns, vec!["value_empty"]);
        assert_eq!(test_support::display_row(&result, 0), vec!["1".to_string()]);
        assert_eq!(result.command_tag, Some(CommandTag::Insert(1)));
    }

    #[tokio::test]
    async fn update_returning_preserves_returned_rows() {
        let db = TestDatabase::new(
            r"
            CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b');
            ",
        );

        let result = db
            .read_write("UPDATE users SET name = 'x' RETURNING id, name")
            .await
            .unwrap();

        assert_eq!(result.data_row_count(), 2);
        assert_eq!(result.command_tag, Some(CommandTag::Update(2)));
    }

    #[tokio::test]
    async fn delete_returning_preserves_returned_rows() {
        let db = TestDatabase::new(
            r"
            CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b');
            ",
        );

        let result = db
            .read_write("DELETE FROM users WHERE id = 1 RETURNING id, name")
            .await
            .unwrap();

        assert_eq!(
            test_support::display_row(&result, 0),
            vec!["1".to_string(), "a".to_string()]
        );
        assert_eq!(result.command_tag, Some(CommandTag::Delete(1)));
    }
}

mod dml_command_tags {
    use super::*;

    #[tokio::test]
    async fn dml_with_trailing_line_comment_returns_affected_rows() {
        let db = TestDatabase::one_user();

        let result = db
            .read_write("DELETE FROM users WHERE id = 1 -- cleanup selected row")
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Delete(1)));
    }

    #[tokio::test]
    async fn with_insert_reports_affected_rows_command_tag() {
        let db = TestDatabase::empty_users();

        let result = db
            .read_write(
                "WITH payload(id) AS (VALUES (1), (2))
                     INSERT INTO users(id) SELECT id FROM payload",
            )
            .await
            .unwrap();

        assert_eq!(result.row_count(), 2);
        assert_eq!(result.command_tag, Some(CommandTag::Insert(2)));
    }

    #[rstest::rstest]
    #[case::unquoted("returning_log")]
    #[case::backtick_quoted("`my returning`")]
    #[case::bracket_quoted("[my returning]")]
    #[tokio::test]
    async fn identifier_containing_returning_reports_affected_rows(#[case] identifier: &str) {
        let (_dir, dsn) = test_support::make_sqlite_db(&format!(
            "CREATE TABLE {identifier}(id INTEGER PRIMARY KEY, name TEXT);"
        ));
        let adapter = SqliteAdapter::new();

        let result = adapter
            .execute_adhoc(
                &dsn,
                &format!("INSERT INTO {identifier}(name) VALUES ('a')"),
                AccessMode::ReadWrite,
            )
            .await
            .unwrap();

        assert_eq!(result.row_count(), 1);
        assert_eq!(result.command_tag, Some(CommandTag::Insert(1)));
    }
}

mod ddl_command_tags {
    use super::*;

    #[tokio::test]
    async fn ddl_returns_schema_refresh_command_tag() {
        let db = TestDatabase::new("");

        let result = db
            .read_write("CREATE TABLE users(id INTEGER PRIMARY KEY)")
            .await
            .unwrap();

        assert_eq!(
            result.command_tag,
            Some(CommandTag::Create("TABLE".to_string()))
        );
    }
}
