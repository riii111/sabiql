use crate::domain::dialect::{Dialect as _, Sqlite};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::adapters::sqlite) enum TableMetadataQueryMode {
    Full,
    FullWithoutRowCount,
    ColumnsAndFks,
}

impl TableMetadataQueryMode {
    const fn include_full_detail(self) -> bool {
        matches!(self, Self::Full | Self::FullWithoutRowCount)
    }

    const fn include_row_count(self) -> bool {
        matches!(self, Self::Full)
    }

    pub(in crate::adapters::sqlite) const fn without_row_count(self) -> Option<Self> {
        match self {
            Self::Full => Some(Self::FullWithoutRowCount),
            Self::FullWithoutRowCount | Self::ColumnsAndFks => None,
        }
    }
}

pub(in crate::adapters::sqlite) fn user_tables_query() -> &'static str {
    r"
    SELECT json_object(
        'sqlite_version', sqlite_version(),
        'tables', json(COALESCE(
            json_group_array(json_object(
                'name', tables.name,
                'type', tables.type,
                'wr', tables.wr,
                'strict', tables.strict,
                'sql', tables.sql
            )),
            '[]'
        ))
    ) AS payload
    FROM (
        SELECT tl.name,
               tl.type,
               tl.wr,
               tl.strict,
               m.sql
        FROM pragma_table_list() AS tl
        LEFT JOIN sqlite_master AS m
          ON m.type IN ('table', 'view')
         AND m.name = tl.name
        WHERE tl.schema = 'main'
          AND tl.type IN ('table', 'virtual')
          AND tl.name NOT LIKE 'sqlite_%'
        ORDER BY tl.name
    ) AS tables
    "
}

pub(in crate::adapters::sqlite) fn preview_metadata_query(table: &str) -> String {
    let table = Sqlite.quote_text(table);
    let columns = metadata_columns_json(&table);
    let table_kind = table_kind_json(&table);
    format!(
        r"
        SELECT json_object(
            'columns', json({columns}),
            'table', {table_kind}
        ) AS payload
        "
    )
}

pub(in crate::adapters::sqlite) fn table_metadata_query(
    table: &str,
    mode: TableMetadataQueryMode,
) -> String {
    let table_literal = Sqlite.quote_text(table);
    let row_count = if mode.include_row_count() {
        format!("(SELECT COUNT(*) FROM {})", Sqlite.quote_identifier(table))
    } else {
        "NULL".to_string()
    };
    let payload = table_metadata_json(&table_literal, &row_count, mode.include_full_detail());
    format!(
        r"
        SELECT {payload} AS payload
        ",
    )
}

pub(in crate::adapters::sqlite) fn table_signatures_query_for_tables(
    table_names: &[&str],
) -> String {
    let table_names = table_names
        .iter()
        .map(|name| format!("CAST({} AS TEXT)", Sqlite.blob_literal(name.as_bytes())))
        .collect::<Vec<_>>()
        .join(", ");
    let payload = table_metadata_json("tl.name", "NULL", true);
    format!(
        r"
        SELECT tl.name, {payload} AS payload
        FROM pragma_table_list() AS tl
        WHERE tl.schema = 'main'
          AND tl.type IN ('table', 'virtual')
          AND tl.name NOT LIKE 'sqlite_%'
          AND tl.name COLLATE BINARY IN ({table_names})
        ORDER BY tl.name
        "
    )
}

fn table_metadata_json(table_expr: &str, row_count: &str, include_full_detail: bool) -> String {
    let table_kind = table_kind_json(table_expr);
    let columns = metadata_columns_json(table_expr);
    let indexes = metadata_indexes_json(table_expr, include_full_detail);
    let foreign_keys = metadata_foreign_keys_json(table_expr);
    let triggers = if include_full_detail {
        format!("json({})", metadata_triggers_json(table_expr))
    } else {
        "json('[]')".to_string()
    };
    let source_ddl = if include_full_detail {
        format!(
            r",
            'source_ddl', (
                SELECT sql FROM sqlite_master
                WHERE type IN ('table', 'view') AND name = {table_expr} COLLATE NOCASE LIMIT 1
            )"
        )
    } else {
        String::new()
    };
    format!(
        r#"json_object(
            'table', {table_kind},
            'columns', json({columns}),
            'indexes', json({indexes}),
            'foreign_keys', json({foreign_keys}),
            'triggers', {triggers},
            'referenced_columns', json(COALESCE((
                SELECT json_group_array(json_object(
                    'name', r.name,
                    'columns', json({referenced_columns})
                ))
                FROM (
                    SELECT DISTINCT f."table" AS name
                    FROM pragma_foreign_key_list({table_expr}) AS f
                    ORDER BY name
                ) AS r
            ), json('[]'))),
            'row_count', {row_count}
            {source_ddl}
        )"#,
        referenced_columns = metadata_columns_json("r.name"),
    )
}

fn table_kind_json(table_expr: &str) -> String {
    format!(
        r"json((
            SELECT json_object('type', kind_tl.type, 'wr', kind_tl.wr, 'strict', kind_tl.strict, 'sql', kind_m.sql)
            FROM pragma_table_list() AS kind_tl
            LEFT JOIN sqlite_master AS kind_m ON kind_m.type IN ('table', 'view') AND kind_m.name = kind_tl.name
            WHERE kind_tl.schema = 'main' AND kind_tl.name = {table_expr} COLLATE NOCASE LIMIT 1
        ))"
    )
}

fn metadata_columns_json(table_expr: &str) -> String {
    format!(
        r#"COALESCE((
            SELECT json_group_array(json_object(
                'cid', c.cid, 'name', c.name, 'type', c.type,
                'notnull', c."notnull", 'dflt_value', c.dflt_value,
                'pk', c.pk, 'hidden', c.hidden
            ))
            FROM (SELECT * FROM pragma_table_xinfo({table_expr}) ORDER BY cid) AS c
        ), json('[]'))"#
    )
}

fn metadata_indexes_json(table_expr: &str, include_full_detail: bool) -> String {
    if !include_full_detail {
        return format!(
            r#"COALESCE((
                SELECT json_group_array(json_object(
                    'name', i.name, 'unique', i."unique", 'partial', i.partial,
                    'columns', json(COALESCE((
                        SELECT json_group_array(json_object(
                            'cid', x.cid, 'name', x.name, 'key', x."key"
                        ))
                        FROM (
                            SELECT * FROM pragma_index_xinfo(i.name)
                            WHERE "key" != 0 ORDER BY seqno
                        ) AS x
                    ), json('[]')))
                ))
                FROM (
                    SELECT * FROM pragma_index_list({table_expr})
                    WHERE "unique" != 0 AND partial = 0 ORDER BY name
                ) AS i
            ), json('[]'))"#
        );
    }
    format!(
        r#"COALESCE((
            SELECT json_group_array(json_object(
                'name', i.name, 'unique', i."unique", 'origin', i.origin,
                'partial', i.partial,
                'columns', json(COALESCE((
                    SELECT json_group_array(json_object(
                        'seqno', x.seqno, 'cid', x.cid, 'name', x.name,
                        'desc', x."desc", 'coll', x.coll, 'key', x."key"
                    ))
                    FROM (SELECT * FROM pragma_index_xinfo(i.name) ORDER BY seqno) AS x
                ), json('[]'))),
                'definition', (
                    SELECT m.sql FROM sqlite_master AS m
                    WHERE m.type = 'index' AND m.name = i.name LIMIT 1
                )
            ))
            FROM (SELECT * FROM pragma_index_list({table_expr}) ORDER BY name) AS i
        ), json('[]'))"#
    )
}

fn metadata_foreign_keys_json(table_expr: &str) -> String {
    format!(
        r#"COALESCE((
            SELECT json_group_array(json_object(
                'id', f.id, 'seq', f.seq, 'table', f."table", 'from', f."from",
                'to', f."to", 'on_update', f.on_update, 'on_delete', f.on_delete
            ))
            FROM (
                SELECT * FROM pragma_foreign_key_list({table_expr}) ORDER BY id, seq
            ) AS f
        ), json('[]'))"#
    )
}

fn metadata_triggers_json(table_expr: &str) -> String {
    format!(
        r"COALESCE((
            SELECT json_group_array(json_object('name', m.name, 'sql', m.sql))
            FROM (
                SELECT name, sql FROM sqlite_master
                WHERE type = 'trigger' AND tbl_name = {table_expr} COLLATE NOCASE
                ORDER BY name
            ) AS m
        ), json('[]'))"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    mod metadata_queries {
        use super::*;

        #[test]
        fn user_tables_uses_table_list() {
            assert!(user_tables_query().contains("pragma_table_list()"));
            assert!(user_tables_query().contains("tl.schema = 'main'"));
            assert!(user_tables_query().contains("tl.type"));
            assert!(user_tables_query().contains("tl.wr"));
            assert!(user_tables_query().contains("tl.strict"));
            assert!(user_tables_query().contains("name NOT LIKE 'sqlite_%'"));
        }
    }

    mod metadata_batch_queries {
        use super::*;

        #[test]
        fn table_detail_combines_metadata_sources() {
            let query = table_metadata_query("users", TableMetadataQueryMode::Full);

            assert!(query.contains("pragma_table_xinfo('users')"));
            assert!(query.contains("pragma_index_list('users')"));
            assert!(query.contains("pragma_foreign_key_list('users')"));
            assert!(query.contains("type = 'trigger'"));
            assert!(query.contains("SELECT COUNT(*) FROM \"users\""));
        }

        #[test]
        fn table_detail_escapes_identifier_and_literal_contexts() {
            let query = table_metadata_query(r#"my'"table"#, TableMetadataQueryMode::Full);

            assert!(query.contains(r#"pragma_table_xinfo('my''"table')"#));
            assert!(query.contains(r#"SELECT COUNT(*) FROM "my'""table""#));
        }

        #[test]
        fn signatures_query_for_tables_encodes_names_and_orders_results() {
            let query = table_signatures_query_for_tables(&[
                "MixedCase",
                "user's table",
                "line\nfeed",
                "line\r\nfeed",
            ]);

            assert!(query.contains(
                "tl.name COLLATE BINARY IN (CAST(X'4D6978656443617365' AS TEXT), CAST(X'757365722773207461626C65' AS TEXT), CAST(X'6C696E650A66656564' AS TEXT), CAST(X'6C696E650D0A66656564' AS TEXT))"
            ));
            assert!(!query.contains("user's table"));
            assert!(!query.contains('\r'));
            assert!(query.contains("ORDER BY tl.name"));
            assert!(query.contains("pragma_table_xinfo(tl.name)"));
            assert!(query.contains("pragma_index_list(tl.name)"));
            assert!(query.contains("pragma_foreign_key_list(tl.name)"));
        }

        #[test]
        fn completion_query_only_loads_unique_index_key_columns() {
            let query = table_metadata_query("users", TableMetadataQueryMode::ColumnsAndFks);

            assert!(query.contains(r#"WHERE "unique" != 0 AND partial = 0"#));
            assert!(query.contains(r#"WHERE "key" != 0"#));
            assert!(!query.contains("'definition'"));
            assert!(!query.contains("'coll'"));
            assert!(!query.contains("'source_ddl'"));
        }

        #[test]
        fn row_count_fallback_keeps_full_detail_payload() {
            let query = table_metadata_query("users", TableMetadataQueryMode::FullWithoutRowCount);

            assert!(!query.contains("SELECT COUNT(*)"));
            assert!(query.contains("'source_ddl'"));
            assert!(query.contains("'definition'"));
        }
    }
}
