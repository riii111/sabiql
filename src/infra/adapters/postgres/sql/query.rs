use crate::domain::dialect::{Dialect as _, Postgres};

use super::super::PostgresAdapter;

impl PostgresAdapter {
    pub(in crate::adapters::postgres) fn tables_query() -> &'static str {
        r"
        SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)
        FROM (
            SELECT
                n.nspname as schema,
                c.relname as name,
                c.reltuples::bigint as row_count_estimate
            FROM pg_class c
            JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE c.relkind = 'r'
              AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
              AND (
                  has_table_privilege(c.oid, 'SELECT')
                  OR has_table_privilege(c.oid, 'INSERT')
                  OR has_table_privilege(c.oid, 'UPDATE')
                  OR has_table_privilege(c.oid, 'DELETE')
                  OR has_table_privilege(c.oid, 'TRUNCATE')
                  OR has_table_privilege(c.oid, 'REFERENCES')
                  OR has_table_privilege(c.oid, 'TRIGGER')
              )
            ORDER BY n.nspname, c.relname
        ) t
        "
    }

    pub(in crate::adapters::postgres) fn table_signatures_query() -> &'static str {
        r"
        SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)
        FROM (
            SELECT
                n.nspname AS schema,
                c.relname AS name,
                md5(
                    COALESCE((
                        SELECT string_agg(
                            a.attname || ':' || pg_catalog.format_type(a.atttypid, a.atttypmod)
                                || ':' || a.attnotnull::text
                                || ':' || COALESCE(pg_get_expr(d.adbin, d.adrelid), ''),
                            '|' ORDER BY a.attnum
                        )
                        FROM pg_attribute a
                        LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
                        WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                    ), '')
                    || '##FK##'
                    || COALESCE((
                        SELECT string_agg(
                            con.conname || ':'
                                || n2.nspname || '.' || c2.relname,
                            '|' ORDER BY con.conname
                        )
                        FROM pg_constraint con
                        JOIN pg_class c2 ON c2.oid = con.confrelid
                        JOIN pg_namespace n2 ON n2.oid = c2.relnamespace
                        WHERE con.conrelid = c.oid AND con.contype = 'f'
                    ), '')
                ) AS signature
            FROM pg_class c
            JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE c.relkind = 'r'
              AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
              AND (
                  has_table_privilege(c.oid, 'SELECT')
                  OR has_table_privilege(c.oid, 'INSERT')
                  OR has_table_privilege(c.oid, 'UPDATE')
                  OR has_table_privilege(c.oid, 'DELETE')
                  OR has_table_privilege(c.oid, 'TRUNCATE')
                  OR has_table_privilege(c.oid, 'REFERENCES')
                  OR has_table_privilege(c.oid, 'TRIGGER')
              )
            ORDER BY n.nspname, c.relname
        ) t
        "
    }

    pub(in crate::adapters::postgres) fn schemas_query() -> &'static str {
        r"
        SELECT COALESCE(json_agg(row_to_json(s)), '[]'::json)
        FROM (
            SELECT nspname as name
            FROM pg_namespace
            WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
              AND nspname NOT LIKE 'pg_temp_%'
              AND nspname NOT LIKE 'pg_toast_temp_%'
            ORDER BY nspname
        ) s
        "
    }

    pub(in crate::adapters::postgres) fn metadata_query() -> String {
        format!(
            "SELECT json_build_object('database_name', current_database(), 'schemas', ({schemas}), 'tables', ({tables}), 'effective_user', current_user)",
            schemas = Self::schemas_query().trim(),
            tables = Self::tables_query().trim(),
        )
    }

    pub(in crate::adapters::postgres) fn columns_query(schema: &str, table: &str) -> String {
        Self::columns_query_for_sql(&Postgres.quote_text(schema), &Postgres.quote_text(table))
    }

    fn columns_query_for_sql(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT COALESCE(json_agg(row_to_json(c) ORDER BY c.ordinal_position), '[]'::json)
            FROM (
                SELECT
                    a.attname as name,
                    pg_catalog.format_type(a.atttypid, a.atttypmod) as data_type,
                    NOT a.attnotnull as nullable,
                    pg_get_expr(d.adbin, d.adrelid) as default,
                    EXISTS (
                        SELECT 1 FROM pg_index i
                        WHERE i.indrelid = cl.oid
                          AND i.indisprimary
                          AND a.attnum = ANY(i.indkey)
                    ) as is_primary_key,
                    EXISTS (
                        SELECT 1 FROM pg_index i
                        WHERE i.indrelid = cl.oid
                          AND i.indisunique
                          AND NOT i.indisprimary
                          AND i.indpred IS NULL
                          AND i.indexprs IS NULL
                          AND array_length(i.indkey, 1) = 1
                          AND a.attnum = ANY(i.indkey)
                    ) as is_unique,
                    col_description(cl.oid, a.attnum) as comment,
                    a.attnum as ordinal_position
                FROM pg_class cl
                JOIN pg_namespace n ON n.oid = cl.relnamespace
                JOIN pg_attribute a ON a.attrelid = cl.oid
                LEFT JOIN pg_attrdef d ON d.adrelid = cl.oid AND d.adnum = a.attnum
                WHERE n.nspname = {schema}
                  AND cl.relname = {table}
                  AND a.attnum > 0
                  AND NOT a.attisdropped
            ) c
            "
        )
    }

    pub(in crate::adapters::postgres) fn preview_pk_columns_query(
        schema: &str,
        table: &str,
    ) -> String {
        format!(
            r"
            SELECT COALESCE(json_agg(a.attname ORDER BY array_position(i.indkey, a.attnum)), '[]'::json)
            FROM pg_index i
            JOIN pg_class c ON c.oid = i.indrelid
            JOIN pg_namespace n ON n.oid = c.relnamespace
            JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY(i.indkey)
            WHERE i.indisprimary
              AND n.nspname = {}
              AND c.relname = {}
            ",
            Postgres.quote_text(schema),
            Postgres.quote_text(table)
        )
    }

    pub(in crate::adapters::postgres) fn build_preview_query(
        schema: &str,
        table: &str,
        order_columns: &[String],
        limit: usize,
        offset: usize,
    ) -> String {
        let order_clause = if order_columns.is_empty() {
            String::new()
        } else {
            let cols = order_columns
                .iter()
                .map(|col| Postgres.quote_identifier(col))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" ORDER BY {cols}")
        };

        format!(
            "SELECT * FROM {}.{}{} LIMIT {} OFFSET {}",
            Postgres.quote_identifier(schema),
            Postgres.quote_identifier(table),
            order_clause,
            limit,
            offset
        )
    }

    pub(in crate::adapters::postgres) fn indexes_query(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT COALESCE(json_agg(row_to_json(i)), '[]'::json)
            FROM (
                SELECT
                    idx.relname as name,
                    array_agg(key_part.column_name ORDER BY key_part.key_position) as columns,
                    ix.indisunique as is_unique,
                    ix.indisprimary as is_primary,
                    bool_or(ix.indpred IS NOT NULL) as is_partial,
                    bool_or(ix.indexprs IS NOT NULL) as has_expression,
                    am.amname as index_type,
                    pg_get_indexdef(idx.oid) as definition
                FROM pg_index ix
                JOIN pg_class idx ON idx.oid = ix.indexrelid
                JOIN pg_class tbl ON tbl.oid = ix.indrelid
                JOIN pg_namespace n ON n.oid = tbl.relnamespace
                JOIN pg_am am ON am.oid = idx.relam
                JOIN LATERAL (
                    SELECT
                        key_part.key_position,
                        CASE
                            WHEN key_part.attnum > 0 THEN a.attname
                            ELSE pg_get_indexdef(idx.oid, key_part.key_position::integer, true)
                        END as column_name
                    FROM unnest(ix.indkey) WITH ORDINALITY AS key_part(attnum, key_position)
                    LEFT JOIN pg_attribute a
                        ON a.attrelid = tbl.oid AND a.attnum = key_part.attnum
                ) key_part ON TRUE
                WHERE n.nspname = {}
                  AND tbl.relname = {}
                GROUP BY idx.relname, ix.indisunique, ix.indisprimary, am.amname, idx.oid
                ORDER BY idx.relname
            ) i
            ",
            Postgres.quote_text(schema),
            Postgres.quote_text(table)
        )
    }

    pub(in crate::adapters::postgres) fn foreign_keys_query(schema: &str, table: &str) -> String {
        Self::foreign_keys_query_for_sql(&Postgres.quote_text(schema), &Postgres.quote_text(table))
    }

    fn foreign_keys_query_for_sql(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT COALESCE(json_agg(row_to_json(fk)), '[]'::json)
            FROM (
                SELECT
                    con.conname as name,
                    n1.nspname as from_schema,
                    c1.relname as from_table,
                    array_agg(a1.attname ORDER BY array_position(con.conkey, a1.attnum)) as from_columns,
                    n2.nspname as to_schema,
                    c2.relname as to_table,
                    array_agg(a2.attname ORDER BY array_position(con.confkey, a2.attnum)) as to_columns,
                    con.confdeltype as on_delete,
                    con.confupdtype as on_update
                FROM pg_constraint con
                JOIN pg_class c1 ON c1.oid = con.conrelid
                JOIN pg_namespace n1 ON n1.oid = c1.relnamespace
                JOIN pg_class c2 ON c2.oid = con.confrelid
                JOIN pg_namespace n2 ON n2.oid = c2.relnamespace
                JOIN pg_attribute a1 ON a1.attrelid = c1.oid AND a1.attnum = ANY(con.conkey)
                JOIN pg_attribute a2 ON a2.attrelid = c2.oid AND a2.attnum = ANY(con.confkey)
                WHERE con.contype = 'f'
                  AND n1.nspname = {schema}
                  AND c1.relname = {table}
                GROUP BY con.conname, n1.nspname, c1.relname, n2.nspname, c2.relname, con.confdeltype, con.confupdtype
            ) fk
            "
        )
    }

    fn rls_query(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT json_build_object(
                'enabled', c.relrowsecurity,
                'force', c.relforcerowsecurity,
                'policies', COALESCE((
                    SELECT json_agg(json_build_object(
                        'name', p.polname,
                        'permissive', p.polpermissive,
                        'roles', COALESCE((
                            SELECT array_agg(r.rolname)
                            FROM pg_roles r
                            WHERE r.oid = ANY(p.polroles)
                        ), ARRAY[]::name[]),
                        'cmd', p.polcmd,
                        'qual', pg_get_expr(p.polqual, p.polrelid),
                        'with_check', pg_get_expr(p.polwithcheck, p.polrelid)
                    ))
                    FROM pg_policy p
                    WHERE p.polrelid = c.oid
                ), '[]'::json)
            )
            FROM pg_class c
            JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = {}
              AND c.relname = {}
            ",
            Postgres.quote_text(schema),
            Postgres.quote_text(table)
        )
    }

    pub(in crate::adapters::postgres) fn triggers_query(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT COALESCE(json_agg(row_to_json(t) ORDER BY t.name), '[]'::json)
            FROM (
                SELECT
                    tg.tgname AS name,
                    pg_get_triggerdef(tg.oid) AS definition
                FROM pg_trigger tg
                JOIN pg_class c ON c.oid = tg.tgrelid
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE NOT tg.tgisinternal
                  AND n.nspname = {}
                  AND c.relname = {}
            ) t
            ",
            Postgres.quote_text(schema),
            Postgres.quote_text(table)
        )
    }

    fn table_info_query(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT row_to_json(t)
            FROM (
                SELECT
                    pg_get_userbyid(c.relowner) AS owner,
                    obj_description(c.oid) AS comment,
                    c.reltuples::bigint AS row_count_estimate
                FROM pg_class c
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = {}
                  AND c.relname = {}
            ) t
            ",
            Postgres.quote_text(schema),
            Postgres.quote_text(table)
        )
    }

    pub(in crate::adapters::postgres) fn table_columns_and_fks_query(
        schema: &str,
        table: &str,
    ) -> String {
        format!(
            r"
            SELECT json_build_object(
                'exists', EXISTS (
                    SELECT 1
                    FROM pg_class c
                    JOIN pg_namespace n ON n.oid = c.relnamespace
                    WHERE n.nspname = {schema}
                      AND c.relname = {table}
                ),
                'columns', ({columns}),
                'foreign_keys', ({fks})
            )
            ",
            schema = Postgres.quote_text(schema),
            table = Postgres.quote_text(table),
            columns = Self::columns_query(schema, table).trim(),
            fks = Self::foreign_keys_query(schema, table).trim(),
        )
    }

    pub(in crate::adapters::postgres) fn batch_table_columns_and_fks_query(
        tables: &[(String, String)],
    ) -> String {
        let values = tables
            .iter()
            .map(|(schema, table)| {
                // Hex encoding keeps every identifier on one line and excludes psql metacommands.
                let literal = |value: &str| {
                    use std::fmt::Write as _;
                    let mut hex = String::with_capacity(value.len() * 2);
                    for byte in value.as_bytes() {
                        write!(&mut hex, "{byte:02x}").expect("writing to a string cannot fail");
                    }
                    format!("convert_from(decode('{hex}', 'hex'), 'UTF8')")
                };
                format!("({}, {})", literal(schema), literal(table))
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r"
            WITH requested(schema_name, table_name) AS (VALUES {values})
            SELECT COALESCE(json_agg(json_build_object(
                'schema', r.schema_name, 'name', r.table_name,
                'detail', json_build_object(
                    'exists', EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                        WHERE n.nspname = r.schema_name AND c.relname = r.table_name),
                    'columns', ({columns}), 'foreign_keys', ({fks})
                )
            )), '[]'::json) FROM requested r
        ",
            columns = Self::columns_query_for_sql("r.schema_name", "r.table_name"),
            fks = Self::foreign_keys_query_for_sql("r.schema_name", "r.table_name")
        )
    }

    pub(in crate::adapters::postgres) fn table_detail_query(schema: &str, table: &str) -> String {
        format!(
            r"
            SELECT json_build_object(
                'exists', EXISTS (
                    SELECT 1
                    FROM pg_class c
                    JOIN pg_namespace n ON n.oid = c.relnamespace
                    WHERE n.nspname = {schema}
                      AND c.relname = {table}
                ),
                'columns', ({columns}),
                'indexes', ({indexes}),
                'foreign_keys', ({fks}),
                'rls', ({rls}),
                'triggers', ({triggers}),
                'table_info', ({table_info})
            )
            ",
            schema = Postgres.quote_text(schema),
            table = Postgres.quote_text(table),
            columns = Self::columns_query(schema, table).trim(),
            indexes = Self::indexes_query(schema, table).trim(),
            fks = Self::foreign_keys_query(schema, table).trim(),
            rls = Self::rls_query(schema, table).trim(),
            triggers = Self::triggers_query(schema, table).trim(),
            table_info = Self::table_info_query(schema, table).trim(),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::adapters::postgres::PostgresAdapter;

    mod preview_query {
        use super::*;

        #[test]
        fn with_primary_key_columns_returns_ordered_preview_query() {
            let sql = PostgresAdapter::build_preview_query(
                "public",
                "users",
                &["id".to_string(), "tenant_id".to_string()],
                100,
                200,
            );

            assert_eq!(
                sql,
                "SELECT * FROM \"public\".\"users\" ORDER BY \"id\", \"tenant_id\" LIMIT 100 OFFSET 200"
            );
        }

        #[test]
        fn without_primary_key_columns_returns_unordered_preview_query() {
            let sql = PostgresAdapter::build_preview_query("public", "users", &[], 100, 0);

            assert_eq!(sql, "SELECT * FROM \"public\".\"users\" LIMIT 100 OFFSET 0");
        }

        #[test]
        fn primary_key_query_returns_json_aggregate_sql() {
            let sql = PostgresAdapter::preview_pk_columns_query("public", "users");

            assert!(
                sql.contains("json_agg(a.attname ORDER BY array_position(i.indkey, a.attnum))")
            );
            assert!(sql.contains("n.nspname = 'public'"));
            assert!(sql.contains("c.relname = 'users'"));
        }
    }

    mod table_signatures_query {
        use super::*;

        #[test]
        fn contains_md5_hash() {
            let sql = PostgresAdapter::table_signatures_query();
            assert!(sql.contains("md5("));
        }

        #[test]
        fn uses_same_filter_as_tables_query() {
            let sig_sql = PostgresAdapter::table_signatures_query();
            let tab_sql = PostgresAdapter::tables_query();

            assert!(sig_sql.contains("c.relkind = 'r'"));
            assert!(
                sig_sql
                    .contains("n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')")
            );
            assert!(sig_sql.contains("has_table_privilege(c.oid, 'SELECT')"));

            // Verify the WHERE clauses share the same filters
            for fragment in [
                "c.relkind = 'r'",
                "n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')",
                "has_table_privilege(c.oid, 'SELECT')",
                "has_table_privilege(c.oid, 'INSERT')",
                "has_table_privilege(c.oid, 'TRIGGER')",
            ] {
                assert!(
                    tab_sql.contains(fragment) && sig_sql.contains(fragment),
                    "Filter mismatch: {fragment}"
                );
            }
        }

        #[test]
        fn includes_fk_separator() {
            let sql = PostgresAdapter::table_signatures_query();
            assert!(sql.contains("'##FK##'"));
        }

        #[test]
        fn includes_json_aggregate_projection() {
            let sql = PostgresAdapter::table_signatures_query();
            assert!(sql.contains("json_agg(row_to_json(t))"));
        }
    }

    mod preview_query_edge_cases {
        use super::*;

        #[test]
        fn schema_name_with_double_quote_is_escaped() {
            let sql = PostgresAdapter::build_preview_query("my\"schema", "users", &[], 100, 0);

            assert_eq!(
                sql,
                "SELECT * FROM \"my\"\"schema\".\"users\" LIMIT 100 OFFSET 0"
            );
        }

        #[test]
        fn table_name_with_double_quote_is_escaped() {
            let sql = PostgresAdapter::build_preview_query("public", "my\"table", &[], 100, 0);

            assert_eq!(
                sql,
                "SELECT * FROM \"public\".\"my\"\"table\" LIMIT 100 OFFSET 0"
            );
        }

        #[test]
        fn order_by_column_with_double_quote_is_escaped() {
            let sql = PostgresAdapter::build_preview_query(
                "public",
                "users",
                &["my\"col".to_string()],
                100,
                0,
            );

            assert_eq!(
                sql,
                "SELECT * FROM \"public\".\"users\" ORDER BY \"my\"\"col\" LIMIT 100 OFFSET 0"
            );
        }
    }

    mod index_metadata_queries {
        use super::*;

        #[test]
        fn indexes_query_expands_key_parts_in_server_order() {
            let sql = PostgresAdapter::indexes_query("public", "users");

            assert!(sql.contains("unnest(ix.indkey) WITH ORDINALITY"));
            assert!(sql.contains("pg_get_indexdef(idx.oid, key_part.key_position::integer, true)"));
            assert!(sql.contains("array_agg(key_part.column_name ORDER BY key_part.key_position)"));
            assert!(sql.contains("bool_or(ix.indpred IS NOT NULL) as is_partial"));
            assert!(sql.contains("bool_or(ix.indexprs IS NOT NULL) as has_expression"));
        }

        #[test]
        fn columns_query_excludes_partial_and_expression_indexes_from_unique_columns() {
            let sql = PostgresAdapter::columns_query("public", "users");

            assert!(sql.contains("AND i.indpred IS NULL"));
            assert!(sql.contains("AND i.indexprs IS NULL"));
        }
    }

    mod table_detail_query {
        use super::*;

        #[test]
        fn wraps_existence_and_all_six_categories_in_json_build_object() {
            let sql = PostgresAdapter::table_detail_query("public", "users");

            assert!(sql.contains("json_build_object("));
            for key in [
                "'exists'",
                "'columns'",
                "'indexes'",
                "'foreign_keys'",
                "'rls'",
                "'triggers'",
                "'table_info'",
            ] {
                assert!(sql.contains(key), "Missing key: {key}");
            }
        }

        #[test]
        fn table_detail_uses_quoted_schema_and_table() {
            let sql = PostgresAdapter::table_detail_query("my_schema", "my_table");

            assert!(sql.contains("'my_schema'"));
            assert!(sql.contains("'my_table'"));
        }
    }

    mod table_columns_and_fks_query {
        use super::*;

        #[test]
        fn batch_uses_one_requested_relation_and_quotes_each_name() {
            let sql = PostgresAdapter::batch_table_columns_and_fks_query(&[
                ("public".into(), "users".into()),
                ("odd'schema".into(), "order's".into()),
            ]);
            assert!(sql.contains("decode('7075626c6963', 'hex')"));
            assert!(sql.contains("decode('6f646427736368656d61', 'hex')"));
            assert!(!sql.contains("odd'schema"));
            assert!(sql.contains("FROM requested r"));
            assert!(sql.contains("n.nspname = r.schema_name"));
            assert!(sql.contains("c1.relname = r.table_name"));
        }

        #[test]
        fn wraps_existence_columns_and_fks_in_json_build_object() {
            let sql = PostgresAdapter::table_columns_and_fks_query("public", "users");

            assert!(sql.contains("json_build_object("));
            assert!(sql.contains("'exists'"));
            assert!(sql.contains("'columns'"));
            assert!(sql.contains("'foreign_keys'"));
            assert!(!sql.contains("'indexes'"));
            assert!(!sql.contains("'rls'"));
            assert!(!sql.contains("'triggers'"));
            assert!(!sql.contains("'table_info'"));
        }

        #[test]
        fn table_columns_and_fks_uses_quoted_schema_and_table() {
            let sql = PostgresAdapter::table_columns_and_fks_query("my_schema", "my_table");

            assert!(sql.contains("'my_schema'"));
            assert!(sql.contains("'my_table'"));
        }
    }

    mod metadata_query_injection {
        use super::*;
        use rstest::rstest;

        const HOSTILE: &str = "'; DROP TABLE users; --";
        const ESCAPED: &str = "'''; DROP TABLE users; --'";

        #[rstest]
        #[case::columns_query(PostgresAdapter::columns_query(HOSTILE, "t"))]
        #[case::columns_query_table(PostgresAdapter::columns_query("public", HOSTILE))]
        #[case::indexes_query(PostgresAdapter::indexes_query(HOSTILE, "t"))]
        #[case::foreign_keys_query(PostgresAdapter::foreign_keys_query(HOSTILE, "t"))]
        #[case::rls_query(PostgresAdapter::rls_query(HOSTILE, "t"))]
        #[case::triggers_query(PostgresAdapter::triggers_query(HOSTILE, "t"))]
        #[case::table_detail_query(PostgresAdapter::table_detail_query(HOSTILE, "t"))]
        #[case::table_detail_query_table(PostgresAdapter::table_detail_query("public", HOSTILE))]
        #[case::table_columns_and_fks_query(PostgresAdapter::table_columns_and_fks_query(
            HOSTILE, "t"
        ))]
        #[case::table_columns_and_fks_query_table(PostgresAdapter::table_columns_and_fks_query(
            "public", HOSTILE
        ))]
        fn hostile_input_is_escaped(#[case] sql: String) {
            assert!(
                sql.contains(ESCAPED),
                "Hostile input must be quote_literal-escaped in: {sql}"
            );
        }
    }

    mod backslash_names {
        use super::*;
        use rstest::rstest;

        #[rstest]
        #[case::path_like("C:\\temp", "E'C:\\\\temp'")]
        #[case::backslash_before_quote("a\\'b", "E'a\\\\''b'")]
        #[case::lone_backslash("\\", "E'\\\\'")]
        fn preview_and_detail_queries_use_escape_string_literals_for_backslashes(
            #[case] name: &str,
            #[case] literal: &str,
        ) {
            for sql in [
                PostgresAdapter::preview_pk_columns_query(name, name),
                PostgresAdapter::table_detail_query(name, name),
            ] {
                assert!(sql.contains(&format!("n.nspname = {literal}")), "{sql}");
                assert!(sql.contains(&format!("c.relname = {literal}")), "{sql}");
            }
        }
    }
}
