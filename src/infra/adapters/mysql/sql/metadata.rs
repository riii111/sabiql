use super::super::capability::MySqlServerCapabilities;
use crate::domain::dialect::{Dialect as _, MySql};
use crate::domain::{Column, TableKind};

pub(in crate::adapters::mysql) const EFFECTIVE_USER_QUERY: &str = "SELECT CURRENT_USER()";
pub(in crate::adapters::mysql) const EFFECTIVE_USER_RESULT_COLUMNS: &[&str] = &["CURRENT_USER()"];
pub(in crate::adapters::mysql) fn requested_table_pairs(tables: &[(String, String)]) -> String {
    tables
        .iter()
        .map(|(schema, name)| {
            format!(
                "({}, {})",
                MySql.blob_literal(schema.as_bytes()),
                MySql.blob_literal(name.as_bytes())
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn requested_tables_predicate(alias: &str, tables: &str) -> String {
    if tables.is_empty() {
        return String::new();
    }
    format!(
        " AND (CAST({alias}TABLE_SCHEMA AS BINARY), CAST({alias}TABLE_NAME AS BINARY)) IN ({tables})"
    )
}

pub(in crate::adapters::mysql) fn tables_query(tables: &str) -> String {
    let predicate = requested_tables_predicate("", tables);
    format!(
        "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT, ENGINE, ROW_FORMAT, TABLE_COLLATION, CREATE_OPTIONS FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = DATABASE(){predicate} AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_SCHEMA, TABLE_NAME"
    )
}
pub(in crate::adapters::mysql) const TABLES_RESULT_COLUMNS: &[&str] = &[
    "TABLE_SCHEMA",
    "TABLE_NAME",
    "TABLE_TYPE",
    "TABLE_ROWS",
    "TABLE_COMMENT",
    "ENGINE",
    "ROW_FORMAT",
    "TABLE_COLLATION",
    "CREATE_OPTIONS",
];
pub(in crate::adapters::mysql) const COLUMN_METADATA_BASE_RESULT_COLUMNS: &[&str] = &[
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
    "PRIMARY_KEY_POSITION",
];
pub(in crate::adapters::mysql) const COLUMN_METADATA_RESULT_COLUMNS: &[&str] = &[
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
    "PRIMARY_KEY_POSITION",
    "CHARACTER_SET_NAME",
    "COLLATION_NAME",
    "GENERATION_EXPRESSION",
];
pub(in crate::adapters::mysql) const COLUMN_METADATA_RESULT_COLUMNS_WITHOUT_GENERATION: &[&str] = &[
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
    "PRIMARY_KEY_POSITION",
    "CHARACTER_SET_NAME",
    "COLLATION_NAME",
];
pub(in crate::adapters::mysql) const PREVIEW_COLUMN_METADATA_RESULT_COLUMNS: &[&str] = &[
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
    "PRIMARY_KEY_POSITION",
    "CHARACTER_SET_NAME",
];
pub(in crate::adapters::mysql) const UNIQUE_COLUMN_RESULT_COLUMNS: &[&str] = &["COLUMN_NAME"];
pub(in crate::adapters::mysql) const FOREIGN_KEY_RESULT_COLUMNS: &[&str] = &[
    "CONSTRAINT_NAME",
    "TABLE_SCHEMA",
    "TABLE_NAME",
    "COLUMN_NAME",
    "REFERENCED_TABLE_SCHEMA",
    "REFERENCED_TABLE_NAME",
    "REFERENCED_COLUMN_NAME",
    "ORDINAL_POSITION",
    "UPDATE_RULE",
    "DELETE_RULE",
];

pub(in crate::adapters::mysql) fn table_query(schema: &str, table: &str) -> String {
    format!(
        "SELECT t.TABLE_SCHEMA, t.TABLE_NAME, t.TABLE_TYPE, t.TABLE_ROWS, t.TABLE_COMMENT, t.ENGINE, t.ROW_FORMAT, t.TABLE_COLLATION, t.CREATE_OPTIONS FROM INFORMATION_SCHEMA.TABLES AS t WHERE t.TABLE_SCHEMA = {} AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW') AND t.TABLE_NAME = {} ORDER BY TABLE_SCHEMA, TABLE_NAME",
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn column_metadata_result_columns(
    capabilities: MySqlServerCapabilities,
) -> &'static [&'static str] {
    if capabilities.supports_generation_expression() {
        COLUMN_METADATA_RESULT_COLUMNS
    } else {
        COLUMN_METADATA_RESULT_COLUMNS_WITHOUT_GENERATION
    }
}

pub(in crate::adapters::mysql) fn columns_query_for_capabilities(
    schema: &str,
    table: &str,
    capabilities: MySqlServerCapabilities,
) -> String {
    let generation_expression = if capabilities.supports_generation_expression() {
        ", c.GENERATION_EXPRESSION"
    } else {
        ""
    };
    format!(
        "SELECT c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION, c.CHARACTER_SET_NAME, c.COLLATION_NAME{generation_expression} FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = {} AND c.TABLE_NAME = {} ORDER BY ORDINAL_POSITION",
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn preview_columns_query(schema: &str, table: &str) -> String {
    format!(
        "SELECT c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION, c.CHARACTER_SET_NAME FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = {} AND c.TABLE_NAME = {} ORDER BY ORDINAL_POSITION",
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn unique_columns_query(schema: &str, table: &str) -> String {
    format!(
        "SELECT MIN(s.COLUMN_NAME) AS COLUMN_NAME FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = {} AND s.TABLE_NAME = {} AND s.NON_UNIQUE = 0 AND s.INDEX_NAME <> 'PRIMARY' GROUP BY s.INDEX_NAME HAVING COUNT(*) = 1 AND COUNT(s.COLUMN_NAME) = 1 AND COUNT(s.SUB_PART) = 0 ORDER BY s.INDEX_NAME",
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn foreign_keys_query(schema: &str, table: &str) -> String {
    format!(
        "SELECT kcu.CONSTRAINT_NAME, kcu.TABLE_SCHEMA, kcu.TABLE_NAME, kcu.COLUMN_NAME, kcu.REFERENCED_TABLE_SCHEMA, kcu.REFERENCED_TABLE_NAME, kcu.REFERENCED_COLUMN_NAME, kcu.ORDINAL_POSITION, rc.UPDATE_RULE, rc.DELETE_RULE FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc INNER JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME INNER JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS AS rc ON rc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND rc.TABLE_NAME = tc.TABLE_NAME AND rc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME WHERE tc.CONSTRAINT_SCHEMA = {} AND tc.TABLE_SCHEMA = {} AND tc.TABLE_NAME = {} AND tc.CONSTRAINT_TYPE = 'FOREIGN KEY' ORDER BY CONSTRAINT_NAME, ORDINAL_POSITION",
        MySql.quote_text(schema),
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

// Hash each metadata record before XOR aggregation to avoid GROUP_CONCAT size limits.
// Keys and ordinal positions make the digest independent of row order.
pub(in crate::adapters::mysql) const TABLE_SIGNATURES_QUERY: &str = r"SELECT t.TABLE_SCHEMA, t.TABLE_NAME, MD5(CONCAT_WS(':', t.TABLE_SCHEMA, t.TABLE_NAME, t.TABLE_TYPE, COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, c.COLUMN_KEY)), 1, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.COLUMNS c WHERE c.TABLE_SCHEMA = t.TABLE_SCHEMA AND c.TABLE_NAME = t.TABLE_NAME), 0), COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, c.COLUMN_KEY)), 17, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.COLUMNS c WHERE c.TABLE_SCHEMA = t.TABLE_SCHEMA AND c.TABLE_NAME = t.TABLE_NAME), 0), COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(s.INDEX_NAME, s.SEQ_IN_INDEX, s.COLUMN_NAME, s.SUB_PART)), 1, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.STATISTICS s WHERE s.TABLE_SCHEMA = t.TABLE_SCHEMA AND s.TABLE_NAME = t.TABLE_NAME AND s.NON_UNIQUE = 0), 0), COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(s.INDEX_NAME, s.SEQ_IN_INDEX, s.COLUMN_NAME, s.SUB_PART)), 17, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.STATISTICS s WHERE s.TABLE_SCHEMA = t.TABLE_SCHEMA AND s.TABLE_NAME = t.TABLE_NAME AND s.NON_UNIQUE = 0), 0), COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(k.CONSTRAINT_NAME, k.COLUMN_NAME, k.ORDINAL_POSITION, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME, r.UPDATE_RULE, r.DELETE_RULE)), 1, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE k JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS r ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.TABLE_NAME = k.TABLE_NAME AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME WHERE k.TABLE_SCHEMA = t.TABLE_SCHEMA AND k.TABLE_NAME = t.TABLE_NAME AND k.REFERENCED_TABLE_NAME IS NOT NULL), 0), COALESCE((SELECT BIT_XOR(CAST(CONV(SUBSTRING(MD5(JSON_ARRAY(k.CONSTRAINT_NAME, k.COLUMN_NAME, k.ORDINAL_POSITION, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME, r.UPDATE_RULE, r.DELETE_RULE)), 17, 16), 16, 10) AS UNSIGNED)) FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE k JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS r ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.TABLE_NAME = k.TABLE_NAME AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME WHERE k.TABLE_SCHEMA = t.TABLE_SCHEMA AND k.TABLE_NAME = t.TABLE_NAME AND k.REFERENCED_TABLE_NAME IS NOT NULL), 0))) AS SIGNATURE FROM INFORMATION_SCHEMA.TABLES t WHERE t.TABLE_SCHEMA = DATABASE() AND t.TABLE_TYPE = 'BASE TABLE' ORDER BY t.TABLE_SCHEMA, t.TABLE_NAME";
pub(in crate::adapters::mysql) const TABLE_SIGNATURES_RESULT_COLUMNS: &[&str] =
    &["TABLE_SCHEMA", "TABLE_NAME", "SIGNATURE"];

pub(in crate::adapters::mysql) fn signature_columns_query(tables: &str) -> String {
    let predicate = requested_tables_predicate("c.", tables);
    format!(
        "SELECT c.TABLE_SCHEMA, c.TABLE_NAME, c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = DATABASE(){predicate} AND c.TABLE_NAME IN (SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE') ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION"
    )
}
pub(in crate::adapters::mysql) const SIGNATURE_COLUMNS_RESULT_COLUMNS: &[&str] = &[
    "TABLE_SCHEMA",
    "TABLE_NAME",
    "COLUMN_NAME",
    "COLUMN_TYPE",
    "IS_NULLABLE",
    "COLUMN_DEFAULT",
    "EXTRA",
    "COLUMN_COMMENT",
    "ORDINAL_POSITION",
    "PRIMARY_KEY_POSITION",
];
pub(in crate::adapters::mysql) fn signature_unique_columns_query(tables: &str) -> String {
    let predicate = requested_tables_predicate("s.", tables);
    format!(
        "SELECT s.TABLE_NAME, MIN(s.COLUMN_NAME) AS COLUMN_NAME FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = DATABASE(){predicate} AND s.NON_UNIQUE = 0 AND s.INDEX_NAME <> 'PRIMARY' GROUP BY s.TABLE_NAME, s.INDEX_NAME HAVING COUNT(*) = 1 AND COUNT(s.COLUMN_NAME) = 1 AND COUNT(s.SUB_PART) = 0 ORDER BY s.TABLE_NAME, s.INDEX_NAME"
    )
}
pub(in crate::adapters::mysql) const SIGNATURE_UNIQUE_COLUMNS_RESULT_COLUMNS: &[&str] =
    &["TABLE_NAME", "COLUMN_NAME"];
pub(in crate::adapters::mysql) fn signature_foreign_keys_query(tables: &str) -> String {
    let predicate = requested_tables_predicate("tc.", tables);
    format!(
        "SELECT kcu.CONSTRAINT_NAME, kcu.TABLE_SCHEMA, kcu.TABLE_NAME, kcu.COLUMN_NAME, kcu.REFERENCED_TABLE_SCHEMA, kcu.REFERENCED_TABLE_NAME, kcu.REFERENCED_COLUMN_NAME, kcu.ORDINAL_POSITION, rc.UPDATE_RULE, rc.DELETE_RULE FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc INNER JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME INNER JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS AS rc ON rc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND rc.TABLE_NAME = tc.TABLE_NAME AND rc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME WHERE tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = DATABASE(){predicate} AND tc.CONSTRAINT_TYPE = 'FOREIGN KEY' ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION"
    )
}

pub(in crate::adapters::mysql) const INDEX_RESULT_COLUMNS: &[&str] = &[
    "INDEX_NAME",
    "NON_UNIQUE",
    "INDEX_TYPE",
    "SEQ_IN_INDEX",
    "COLUMN_NAME",
    "SUB_PART",
    "EXPRESSION",
    "COLLATION",
    "IS_VISIBLE",
];
pub(in crate::adapters::mysql) const INDEX_RESULT_COLUMNS_WITHOUT_EXPRESSION: &[&str] = &[
    "INDEX_NAME",
    "NON_UNIQUE",
    "INDEX_TYPE",
    "SEQ_IN_INDEX",
    "COLUMN_NAME",
    "SUB_PART",
    "COLLATION",
    "IS_VISIBLE",
];
pub(in crate::adapters::mysql) const INDEX_RESULT_COLUMNS_LEGACY: &[&str] = &[
    "INDEX_NAME",
    "NON_UNIQUE",
    "INDEX_TYPE",
    "SEQ_IN_INDEX",
    "COLUMN_NAME",
    "SUB_PART",
    "COLLATION",
];
pub(in crate::adapters::mysql) const TRIGGER_NAME_RESULT_COLUMNS: &[&str] = &["TRIGGER_NAME"];
pub(in crate::adapters::mysql) const TRIGGER_SHOW_CREATE_RESULT_COLUMNS: &[&str] =
    &["Trigger", "sql_mode", "SQL Original Statement"];
const TABLE_SHOW_CREATE_RESULT_COLUMNS: &[&str] = &["Table", "Create Table"];
const VIEW_SHOW_CREATE_RESULT_COLUMNS: &[&str] = &["View", "Create View"];

pub(in crate::adapters::mysql) fn index_result_columns(
    capabilities: MySqlServerCapabilities,
) -> &'static [&'static str] {
    match (
        capabilities.supports_statistics_expression(),
        capabilities.supports_statistics_visibility(),
    ) {
        (true, _) => INDEX_RESULT_COLUMNS,
        (false, true) => INDEX_RESULT_COLUMNS_WITHOUT_EXPRESSION,
        (false, false) => INDEX_RESULT_COLUMNS_LEGACY,
    }
}

pub(in crate::adapters::mysql) fn indexes_query_for_capabilities(
    schema: &str,
    table: &str,
    capabilities: MySqlServerCapabilities,
) -> String {
    let expression = if capabilities.supports_statistics_expression() {
        ", s.EXPRESSION"
    } else {
        ""
    };
    let visibility = if capabilities.supports_statistics_visibility() {
        ", s.IS_VISIBLE"
    } else {
        ""
    };
    format!(
        "SELECT s.INDEX_NAME, s.NON_UNIQUE, s.INDEX_TYPE, s.SEQ_IN_INDEX, s.COLUMN_NAME, s.SUB_PART{expression}, s.COLLATION{visibility} FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = {} AND s.TABLE_NAME = {} ORDER BY INDEX_NAME, SEQ_IN_INDEX",
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn trigger_names_query(schema: &str, table: &str) -> String {
    format!(
        "SELECT TRIGGER_NAME FROM INFORMATION_SCHEMA.TRIGGERS WHERE TRIGGER_SCHEMA = {} AND EVENT_OBJECT_SCHEMA = {} AND EVENT_OBJECT_TABLE = {} ORDER BY EVENT_MANIPULATION, ACTION_TIMING, ACTION_ORDER",
        MySql.quote_text(schema),
        MySql.quote_text(schema),
        MySql.quote_text(table),
    )
}

pub(in crate::adapters::mysql) fn show_create_trigger_query(schema: &str, trigger: &str) -> String {
    format!(
        "SHOW CREATE TRIGGER {}.{}",
        MySql.quote_identifier(schema),
        MySql.quote_identifier(trigger),
    )
}

pub(in crate::adapters::mysql) fn show_create_query(table: &str, kind: TableKind) -> String {
    let object_type = if kind == TableKind::View {
        "VIEW"
    } else {
        "TABLE"
    };
    format!(
        "SHOW CREATE {object_type} {}",
        MySql.quote_identifier(table)
    )
}

pub(in crate::adapters::mysql) fn show_create_result_columns(
    kind: TableKind,
) -> &'static [&'static str] {
    if kind == TableKind::View {
        VIEW_SHOW_CREATE_RESULT_COLUMNS
    } else {
        TABLE_SHOW_CREATE_RESULT_COLUMNS
    }
}

const PREVIEW_IDENTITY_ALIAS_PREFIX: &str = "__sabiql_row_identity_";

pub(in crate::adapters::mysql) fn build_preview_query(
    schema: &str,
    table: &str,
    order_columns: &[String],
    visible_columns: &[Column],
    identity_columns: &[Column],
    limit: usize,
    offset: usize,
) -> String {
    let visible_select = visible_columns
        .iter()
        .map(|column| MySql.quote_identifier(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let identity_select = identity_columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            format!(
                "{} AS {}",
                MySql.quote_identifier(&column.name),
                MySql.quote_identifier(&preview_identity_alias(index)),
            )
        })
        .collect::<Vec<_>>();
    let columns = std::iter::once(visible_select)
        .chain(identity_select)
        .filter(|select| !select.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let order_by = order_columns
        .iter()
        .map(|column| MySql.quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let order_clause = if order_by.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {order_by}")
    };
    format!(
        "SELECT {columns} FROM {}.{}{order_clause} LIMIT {limit} OFFSET {offset}",
        MySql.quote_identifier(schema),
        MySql.quote_identifier(table),
    )
}

pub(in crate::adapters::mysql) fn preview_identity_alias(index: usize) -> String {
    format!("{PREVIEW_IDENTITY_ALIAS_PREFIX}{index}")
}

pub(in crate::adapters::mysql) fn build_metadata_select_query(
    query: &str,
    source_alias: &str,
    marker_alias: &str,
) -> String {
    format!(
        "WITH {source_alias} AS (SELECT * FROM (({query}\n) LIMIT 0) AS __sabiql_metadata_inner) SELECT {source_alias}.* FROM {source_alias} RIGHT JOIN (SELECT 1 AS {marker_alias}) AS __sabiql_metadata_marker ON TRUE"
    )
}

pub(in crate::adapters::mysql) fn build_legacy_metadata_select_query(
    query: &str,
    source_alias: &str,
    marker_alias: &str,
) -> String {
    format!(
        "SELECT {source_alias}.* FROM (SELECT * FROM ({query}) AS __sabiql_metadata_inner LIMIT 0) AS {source_alias} RIGHT JOIN (SELECT 1 AS {marker_alias}) AS __sabiql_metadata_marker ON TRUE"
    )
}

#[cfg(test)]
mod tests {
    use super::super::super::metadata_test_support::column;
    use super::*;

    #[test]
    fn metadata_queries_escape_literals_and_preserve_scope_conditions() {
        let schema = "app\\\n\r\t\u{0008}\u{001a}'";
        let table = "items\\\n\r\t\u{0008}\u{001a}'";

        assert_eq!(EFFECTIVE_USER_QUERY, "SELECT CURRENT_USER()");
        assert_eq!(EFFECTIVE_USER_RESULT_COLUMNS, &["CURRENT_USER()"][..]);

        assert_eq!(
            MySql.quote_text(schema),
            format!(
                "'app{}{}{}{}{}{}{}'",
                r"\\", r"\n", r"\r", r"\t", r"\b", r"\Z", r"\'",
            )
        );
        assert_eq!(
            MySql.quote_text(table),
            format!(
                "'items{}{}{}{}{}{}{}'",
                r"\\", r"\n", r"\r", r"\t", r"\b", r"\Z", r"\'",
            )
        );

        let quoted_schema = MySql.quote_text(schema);
        let quoted_table = MySql.quote_text(table);

        let table_sql = table_query(schema, table);
        assert_eq!(
            table_sql,
            format!(
                "SELECT t.TABLE_SCHEMA, t.TABLE_NAME, t.TABLE_TYPE, t.TABLE_ROWS, t.TABLE_COMMENT, t.ENGINE, t.ROW_FORMAT, t.TABLE_COLLATION, t.CREATE_OPTIONS FROM INFORMATION_SCHEMA.TABLES AS t WHERE t.TABLE_SCHEMA = {quoted_schema} AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW') AND t.TABLE_NAME = {quoted_table} ORDER BY TABLE_SCHEMA, TABLE_NAME"
            )
        );

        let columns_sql =
            columns_query_for_capabilities(schema, table, MySqlServerCapabilities::default());
        assert_eq!(
            columns_sql,
            format!(
                "SELECT c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION, c.CHARACTER_SET_NAME, c.COLLATION_NAME, c.GENERATION_EXPRESSION FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = {quoted_schema} AND c.TABLE_NAME = {quoted_table} ORDER BY ORDINAL_POSITION"
            )
        );

        let preview_columns_sql = preview_columns_query(schema, table);
        assert_eq!(
            preview_columns_sql,
            format!(
                "SELECT c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION, c.CHARACTER_SET_NAME FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = {quoted_schema} AND c.TABLE_NAME = {quoted_table} ORDER BY ORDINAL_POSITION"
            )
        );

        let unique_columns_sql = unique_columns_query(schema, table);
        assert_eq!(
            unique_columns_sql,
            format!(
                "SELECT MIN(s.COLUMN_NAME) AS COLUMN_NAME FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = {quoted_schema} AND s.TABLE_NAME = {quoted_table} AND s.NON_UNIQUE = 0 AND s.INDEX_NAME <> 'PRIMARY' GROUP BY s.INDEX_NAME HAVING COUNT(*) = 1 AND COUNT(s.COLUMN_NAME) = 1 AND COUNT(s.SUB_PART) = 0 ORDER BY s.INDEX_NAME"
            )
        );

        let foreign_keys_sql = foreign_keys_query(schema, table);
        assert_eq!(
            foreign_keys_sql,
            format!(
                "SELECT kcu.CONSTRAINT_NAME, kcu.TABLE_SCHEMA, kcu.TABLE_NAME, kcu.COLUMN_NAME, kcu.REFERENCED_TABLE_SCHEMA, kcu.REFERENCED_TABLE_NAME, kcu.REFERENCED_COLUMN_NAME, kcu.ORDINAL_POSITION, rc.UPDATE_RULE, rc.DELETE_RULE FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc INNER JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME INNER JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS AS rc ON rc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND rc.TABLE_NAME = tc.TABLE_NAME AND rc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME WHERE tc.CONSTRAINT_SCHEMA = {quoted_schema} AND tc.TABLE_SCHEMA = {quoted_schema} AND tc.TABLE_NAME = {quoted_table} AND tc.CONSTRAINT_TYPE = 'FOREIGN KEY' ORDER BY CONSTRAINT_NAME, ORDINAL_POSITION"
            )
        );

        let indexes_sql =
            indexes_query_for_capabilities(schema, table, MySqlServerCapabilities::default());
        assert_eq!(
            indexes_sql,
            format!(
                "SELECT s.INDEX_NAME, s.NON_UNIQUE, s.INDEX_TYPE, s.SEQ_IN_INDEX, s.COLUMN_NAME, s.SUB_PART, s.EXPRESSION, s.COLLATION, s.IS_VISIBLE FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = {quoted_schema} AND s.TABLE_NAME = {quoted_table} ORDER BY INDEX_NAME, SEQ_IN_INDEX"
            )
        );

        let triggers_sql = trigger_names_query(schema, table);
        assert_eq!(
            triggers_sql,
            format!(
                "SELECT TRIGGER_NAME FROM INFORMATION_SCHEMA.TRIGGERS WHERE TRIGGER_SCHEMA = {quoted_schema} AND EVENT_OBJECT_SCHEMA = {quoted_schema} AND EVENT_OBJECT_TABLE = {quoted_table} ORDER BY EVENT_MANIPULATION, ACTION_TIMING, ACTION_ORDER"
            )
        );

        assert_eq!(
            tables_query(""),
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT, ENGINE, ROW_FORMAT, TABLE_COLLATION, CREATE_OPTIONS FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_SCHEMA, TABLE_NAME"
        );
        assert_eq!(
            signature_columns_query(""),
            "SELECT c.TABLE_SCHEMA, c.TABLE_NAME, c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, c.COLUMN_DEFAULT, c.EXTRA, c.COLUMN_COMMENT, c.ORDINAL_POSITION, kcu.ORDINAL_POSITION AS PRIMARY_KEY_POSITION FROM INFORMATION_SCHEMA.COLUMNS AS c LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc ON tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA AND tc.TABLE_NAME = c.TABLE_NAME AND tc.CONSTRAINT_NAME = 'PRIMARY' AND tc.CONSTRAINT_TYPE = 'PRIMARY KEY' LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND kcu.COLUMN_NAME = c.COLUMN_NAME WHERE c.TABLE_SCHEMA = DATABASE() AND c.TABLE_NAME IN (SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE') ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION"
        );
        assert_eq!(
            signature_unique_columns_query(""),
            "SELECT s.TABLE_NAME, MIN(s.COLUMN_NAME) AS COLUMN_NAME FROM INFORMATION_SCHEMA.STATISTICS AS s WHERE s.TABLE_SCHEMA = DATABASE() AND s.NON_UNIQUE = 0 AND s.INDEX_NAME <> 'PRIMARY' GROUP BY s.TABLE_NAME, s.INDEX_NAME HAVING COUNT(*) = 1 AND COUNT(s.COLUMN_NAME) = 1 AND COUNT(s.SUB_PART) = 0 ORDER BY s.TABLE_NAME, s.INDEX_NAME"
        );
        assert_eq!(
            signature_foreign_keys_query(""),
            "SELECT kcu.CONSTRAINT_NAME, kcu.TABLE_SCHEMA, kcu.TABLE_NAME, kcu.COLUMN_NAME, kcu.REFERENCED_TABLE_SCHEMA, kcu.REFERENCED_TABLE_NAME, kcu.REFERENCED_COLUMN_NAME, kcu.ORDINAL_POSITION, rc.UPDATE_RULE, rc.DELETE_RULE FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc INNER JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu ON kcu.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND kcu.TABLE_SCHEMA = tc.TABLE_SCHEMA AND kcu.TABLE_NAME = tc.TABLE_NAME AND kcu.CONSTRAINT_NAME = tc.CONSTRAINT_NAME INNER JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS AS rc ON rc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND rc.TABLE_NAME = tc.TABLE_NAME AND rc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME WHERE tc.CONSTRAINT_SCHEMA = DATABASE() AND tc.TABLE_SCHEMA = DATABASE() AND tc.CONSTRAINT_TYPE = 'FOREIGN KEY' ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION"
        );

        assert_eq!(
            TABLES_RESULT_COLUMNS,
            &[
                "TABLE_SCHEMA",
                "TABLE_NAME",
                "TABLE_TYPE",
                "TABLE_ROWS",
                "TABLE_COMMENT",
                "ENGINE",
                "ROW_FORMAT",
                "TABLE_COLLATION",
                "CREATE_OPTIONS"
            ]
        );
        assert_eq!(
            COLUMN_METADATA_RESULT_COLUMNS,
            &[
                "COLUMN_NAME",
                "COLUMN_TYPE",
                "IS_NULLABLE",
                "COLUMN_DEFAULT",
                "EXTRA",
                "COLUMN_COMMENT",
                "ORDINAL_POSITION",
                "PRIMARY_KEY_POSITION",
                "CHARACTER_SET_NAME",
                "COLLATION_NAME",
                "GENERATION_EXPRESSION",
            ]
        );
        assert_eq!(
            PREVIEW_COLUMN_METADATA_RESULT_COLUMNS,
            &[
                "COLUMN_NAME",
                "COLUMN_TYPE",
                "IS_NULLABLE",
                "COLUMN_DEFAULT",
                "EXTRA",
                "COLUMN_COMMENT",
                "ORDINAL_POSITION",
                "PRIMARY_KEY_POSITION",
                "CHARACTER_SET_NAME",
            ]
        );
        assert_eq!(UNIQUE_COLUMN_RESULT_COLUMNS, &["COLUMN_NAME"]);
        assert_eq!(
            FOREIGN_KEY_RESULT_COLUMNS,
            &[
                "CONSTRAINT_NAME",
                "TABLE_SCHEMA",
                "TABLE_NAME",
                "COLUMN_NAME",
                "REFERENCED_TABLE_SCHEMA",
                "REFERENCED_TABLE_NAME",
                "REFERENCED_COLUMN_NAME",
                "ORDINAL_POSITION",
                "UPDATE_RULE",
                "DELETE_RULE",
            ]
        );
        assert_eq!(
            SIGNATURE_COLUMNS_RESULT_COLUMNS,
            &[
                "TABLE_SCHEMA",
                "TABLE_NAME",
                "COLUMN_NAME",
                "COLUMN_TYPE",
                "IS_NULLABLE",
                "COLUMN_DEFAULT",
                "EXTRA",
                "COLUMN_COMMENT",
                "ORDINAL_POSITION",
                "PRIMARY_KEY_POSITION",
            ]
        );
        assert_eq!(
            SIGNATURE_UNIQUE_COLUMNS_RESULT_COLUMNS,
            &["TABLE_NAME", "COLUMN_NAME"]
        );
        assert_eq!(
            INDEX_RESULT_COLUMNS,
            &[
                "INDEX_NAME",
                "NON_UNIQUE",
                "INDEX_TYPE",
                "SEQ_IN_INDEX",
                "COLUMN_NAME",
                "SUB_PART",
                "EXPRESSION",
                "COLLATION",
                "IS_VISIBLE",
            ]
        );
    }

    #[test]
    fn show_create_trigger_quotes_schema_and_trigger_identifiers() {
        assert_eq!(
            show_create_trigger_query("app`db", "audit`log"),
            "SHOW CREATE TRIGGER `app``db`.`audit``log`"
        );
    }

    #[test]
    fn show_create_query_uses_object_kind_and_identifier_quoting() {
        assert_eq!(
            show_create_query("table`name", TableKind::Table),
            "SHOW CREATE TABLE `table``name`"
        );
        assert_eq!(
            show_create_query("view_name", TableKind::View),
            "SHOW CREATE VIEW `view_name`"
        );
        assert_eq!(
            show_create_result_columns(TableKind::Table),
            &["Table", "Create Table"]
        );
        assert_eq!(
            show_create_result_columns(TableKind::View),
            &["View", "Create View"]
        );
    }

    #[test]
    fn preview_query_lists_visible_and_hidden_identity_columns() {
        let columns = vec![column("id", "int"), column("display", "text")];
        assert_eq!(
            build_preview_query(
                "app",
                "items",
                &["id".to_string()],
                &columns,
                &[],
                500,
                1000,
            ),
            "SELECT `id`, `display` FROM `app`.`items` ORDER BY `id` LIMIT 500 OFFSET 1000"
        );

        let visible_columns = vec![column("payload", "text")];
        let identity_columns = vec![column("id", "int")];
        assert_eq!(
            build_preview_query(
                "app",
                "items",
                &["id".to_string()],
                &visible_columns,
                &identity_columns,
                10,
                0,
            ),
            "SELECT `payload`, `id` AS `__sabiql_row_identity_0` FROM `app`.`items` ORDER BY `id` LIMIT 10 OFFSET 0"
        );

        assert_eq!(
            build_preview_query("app", "items", &[], &visible_columns, &[], 10, 0,),
            "SELECT `payload` FROM `app`.`items` LIMIT 10 OFFSET 0"
        );
    }

    #[test]
    fn metadata_queries_follow_server_catalog_capabilities() {
        let mysql_57 = MySqlServerCapabilities::from_version("5.7.44", 0);
        assert_eq!(
            column_metadata_result_columns(mysql_57),
            COLUMN_METADATA_RESULT_COLUMNS
        );
        let columns = columns_query_for_capabilities("app", "items", mysql_57);
        assert!(columns.contains("GENERATION_EXPRESSION"));
        assert_eq!(index_result_columns(mysql_57), INDEX_RESULT_COLUMNS_LEGACY);
        let indexes = indexes_query_for_capabilities("app", "items", mysql_57);
        assert!(!indexes.contains("EXPRESSION"));
        assert!(!indexes.contains("IS_VISIBLE"));

        let mysql_80 = MySqlServerCapabilities::from_version("8.0.12", 1);
        assert_eq!(
            index_result_columns(mysql_80),
            INDEX_RESULT_COLUMNS_WITHOUT_EXPRESSION
        );
        let indexes = indexes_query_for_capabilities("app", "items", mysql_80);
        assert!(!indexes.contains("s.EXPRESSION"));
        assert!(indexes.contains("s.IS_VISIBLE"));

        let mysql_84 = MySqlServerCapabilities::from_version("8.4.10", 0);
        assert_eq!(
            column_metadata_result_columns(mysql_84),
            COLUMN_METADATA_RESULT_COLUMNS
        );
        assert_eq!(index_result_columns(mysql_84), INDEX_RESULT_COLUMNS);
        assert!(
            columns_query_for_capabilities("app", "items", mysql_84)
                .contains("GENERATION_EXPRESSION")
        );
        assert!(indexes_query_for_capabilities("app", "items", mysql_84).contains("s.EXPRESSION"));
    }

    #[test]
    fn legacy_metadata_fallback_uses_derived_tables_instead_of_ctes() {
        let query = build_legacy_metadata_select_query("SELECT id FROM items", "source", "marker");
        assert!(query.starts_with("SELECT source.* FROM (SELECT * FROM (SELECT id FROM items)"));
        assert!(!query.starts_with("WITH "));
        assert!(
            query.ends_with("RIGHT JOIN (SELECT 1 AS marker) AS __sabiql_metadata_marker ON TRUE")
        );
    }
}
