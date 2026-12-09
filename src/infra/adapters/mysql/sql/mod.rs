mod metadata;

pub(super) use metadata::{
    COLUMN_METADATA_BASE_RESULT_COLUMNS, EFFECTIVE_USER_QUERY, EFFECTIVE_USER_RESULT_COLUMNS,
    FOREIGN_KEY_RESULT_COLUMNS, PREVIEW_COLUMN_METADATA_RESULT_COLUMNS,
    SIGNATURE_COLUMNS_RESULT_COLUMNS, SIGNATURE_UNIQUE_COLUMNS_RESULT_COLUMNS,
    TABLE_SIGNATURES_QUERY, TABLE_SIGNATURES_RESULT_COLUMNS, TABLES_RESULT_COLUMNS,
    TRIGGER_NAME_RESULT_COLUMNS, TRIGGER_SHOW_CREATE_RESULT_COLUMNS, UNIQUE_COLUMN_RESULT_COLUMNS,
    build_legacy_metadata_select_query, build_metadata_select_query, build_preview_query,
    column_metadata_result_columns, columns_query_for_capabilities, foreign_keys_query,
    index_result_columns, indexes_query_for_capabilities, preview_columns_query,
    preview_identity_alias, requested_table_pairs, show_create_query, show_create_result_columns,
    show_create_trigger_query, signature_columns_query, signature_foreign_keys_query,
    signature_unique_columns_query, table_query, tables_query, trigger_names_query,
    unique_columns_query,
};

#[allow(unused_imports, reason = "re-exported for MySQL metadata unit tests")]
pub(super) use metadata::{COLUMN_METADATA_RESULT_COLUMNS, INDEX_RESULT_COLUMNS};
