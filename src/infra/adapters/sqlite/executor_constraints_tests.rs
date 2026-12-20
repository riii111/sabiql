use super::*;

#[tokio::test]
async fn foreign_key_restrict_rejects_parent_delete_with_child_row() {
    let db = TestDatabase::new(
        r"
            CREATE TABLE orgs(id INTEGER PRIMARY KEY);
            CREATE TABLE users(
                id INTEGER PRIMARY KEY,
                org_id INTEGER REFERENCES orgs(id) ON DELETE RESTRICT
            );
            INSERT INTO orgs(id) VALUES (1);
            INSERT INTO users(id, org_id) VALUES (1, 1);
            ",
    );

    let result = db.write("DELETE FROM orgs WHERE id = 1").await;
    let children = db.read_only("SELECT id FROM users").await.unwrap();

    assert!(matches!(
        result,
        Err(DbOperationError::QueryFailed(details))
            if details.contains("FOREIGN KEY constraint failed")
    ));
    assert_eq!(
        test_support::display_row(&children, 0),
        vec!["1".to_string()]
    );
}

#[tokio::test]
async fn unique_constraint_failure_keeps_sqlite_details() {
    let db = TestDatabase::new(
        "CREATE TABLE users(id INTEGER PRIMARY KEY, email TEXT UNIQUE NOT NULL);",
    );

    db.write("INSERT INTO users(id, email) VALUES (1, 'a@example.com')")
        .await
        .unwrap();

    let result = db
        .write("INSERT INTO users(id, email) VALUES (2, 'a@example.com')")
        .await;

    assert!(matches!(
        result,
        Err(DbOperationError::QueryFailed(details))
            if details.contains("UNIQUE constraint failed: users.email")
    ));
}

#[tokio::test]
async fn syntax_error_stays_query_failed_with_details() {
    let db = TestDatabase::new("");

    let result = db.read_only("SELEKT 1").await;

    assert!(matches!(result, Err(DbOperationError::QueryFailed(message))
                if message.to_ascii_lowercase().contains("syntax error")));
}

#[tokio::test]
async fn foreign_key_cascade_applies_to_parent_delete() {
    let db = TestDatabase::new(
        r"
            CREATE TABLE orgs(id INTEGER PRIMARY KEY);
            CREATE TABLE users(
                id INTEGER PRIMARY KEY,
                org_id INTEGER REFERENCES orgs(id) ON DELETE CASCADE
            );
            INSERT INTO orgs(id) VALUES (1);
            INSERT INTO users(id, org_id) VALUES (1, 1);
            ",
    );

    let result = db.write("DELETE FROM orgs WHERE id = 1").await.unwrap();
    let children = db.read_only("SELECT id FROM users").await.unwrap();

    assert_eq!(result.affected_rows, 1);
    assert_eq!(children.data_row_count(), 0);
}

#[tokio::test]
async fn returns_affected_rows() {
    let db = TestDatabase::new(
        r"
            CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT);
            INSERT INTO users(id, name) VALUES (1, 'a'), (2, 'b');
            ",
    );

    let result = db
        .write("DELETE FROM users WHERE id IN (1, 2)")
        .await
        .unwrap();

    assert_eq!(result.affected_rows, 2);
}
