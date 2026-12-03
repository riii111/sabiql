use std::collections::HashSet;

use crate::domain::QueryValue;
use crate::model::shared::scroll::ScrollOffset;
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Default)]
pub struct RowDetailState {
    display_text: String,
    json_text: String,
    line_count: usize,
    content_width: usize,
    scroll_offset: ScrollOffset,
    horizontal_offset: ScrollOffset,
    active: bool,
}

impl RowDetailState {
    pub fn open(columns: &[String], cells: &[String]) -> Self {
        let display_text = Self::display_text(columns, cells);

        let json_text = serde_json::to_string_pretty(&row_json(
            columns,
            cells.iter().map(|cell| infer_json_value(cell)),
        ))
        .unwrap_or_else(|_| "{}".to_string());

        Self::from_text(display_text, json_text)
    }

    pub fn open_with_values(columns: &[String], values: &[QueryValue]) -> Self {
        let cells = values
            .iter()
            .map(QueryValue::display_value)
            .collect::<Vec<_>>();
        let display_text = Self::display_text(columns, &cells);
        let json_text =
            serde_json::to_string_pretty(&row_json(columns, values.iter().map(sqlite_json_value)))
                .unwrap_or_else(|_| "{}".to_string());
        Self::from_text(display_text, json_text)
    }

    fn from_text(display_text: String, json_text: String) -> Self {
        let mut line_count = 0;
        let mut content_width = 0;
        for line in display_text.lines() {
            line_count += 1;
            content_width = content_width.max(UnicodeWidthStr::width(line));
        }

        Self {
            display_text,
            json_text,
            line_count,
            content_width,
            active: true,
            ..Self::default()
        }
    }

    fn display_text(columns: &[String], cells: &[String]) -> String {
        let mut display_lines = Vec::new();
        for (column, cell) in columns.iter().zip(cells.iter()) {
            display_lines.push(column.clone());
            for line in cell.lines() {
                display_lines.push(format!("  {line}"));
            }
            display_lines.push(String::new());
        }
        display_lines.join("\n") + "\n"
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn content(&self) -> &str {
        &self.display_text
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset.get()
    }

    pub fn horizontal_offset(&self) -> usize {
        self.horizontal_offset.get()
    }

    pub fn max_scroll(&self, visible_rows: usize) -> usize {
        self.line_count().saturating_sub(visible_rows.max(1))
    }

    pub fn max_horizontal_scroll(&self, visible_columns: usize) -> usize {
        self.content_width().saturating_sub(visible_columns.max(1))
    }

    pub fn scroll_up_by(&mut self, delta: usize) {
        self.scroll_offset.backward(delta);
    }

    pub fn scroll_down_by(&mut self, delta: usize, visible_rows: usize) {
        let max = self.max_scroll(visible_rows);
        self.scroll_offset.forward(delta, max);
    }

    pub fn scroll_to_start(&mut self) {
        self.scroll_offset.set(0);
    }

    pub fn scroll_to_end(&mut self, visible_rows: usize) {
        self.scroll_offset.set(self.max_scroll(visible_rows));
    }

    pub fn scroll_left_by(&mut self, delta: usize) {
        self.horizontal_offset.backward(delta);
    }

    pub fn scroll_right_by(&mut self, delta: usize, visible_columns: usize) {
        let max = self.max_horizontal_scroll(visible_columns);
        self.horizontal_offset.forward(delta, max);
    }

    pub fn clamp_scroll(&mut self, visible_rows: usize, visible_columns: usize) {
        let max_vertical = self.max_scroll(visible_rows);
        let max_horizontal = self.max_horizontal_scroll(visible_columns);
        self.scroll_offset.clamp(max_vertical);
        self.horizontal_offset.clamp(max_horizontal);
    }

    pub fn line_count(&self) -> usize {
        self.line_count.max(1)
    }

    pub fn content_width(&self) -> usize {
        self.content_width.max(1)
    }

    pub fn content_for_yank(&self) -> String {
        self.display_text.clone()
    }

    pub fn json_for_yank(&self) -> String {
        self.json_text.clone()
    }
}

fn sqlite_json_value(value: &QueryValue) -> Value {
    match value {
        QueryValue::Null => Value::Null,
        QueryValue::Text(value) => Value::String(value.clone()),
        QueryValue::Blob(_) => Value::String(value.copy_value()),
        QueryValue::SqlLiteral(value) => {
            serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.clone()))
        }
    }
}

fn row_json<I>(columns: &[String], values: I) -> Value
where
    I: IntoIterator<Item = Value>,
{
    let mut names = HashSet::with_capacity(columns.len());
    if columns.iter().any(|column| !names.insert(column)) {
        Value::Array(
            columns
                .iter()
                .zip(values)
                .map(|(column, value)| {
                    Value::Object(std::iter::once((column.clone(), value)).collect())
                })
                .collect(),
        )
    } else {
        Value::Object(columns.iter().cloned().zip(values).collect())
    }
}

fn infer_json_value(cell: &str) -> Value {
    if cell.is_empty() {
        return Value::Null;
    }
    if let Ok(value) = serde_json::from_str::<Value>(cell) {
        return value;
    }
    Value::String(cell.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_cell_displays_column_name_only() {
        let state = RowDetailState::open(&["name".to_string()], &[String::new()]);

        assert!(state.content().contains("name"));
        assert!(state.json_for_yank().contains("\"name\": null"));
        assert!(state.content_for_yank().contains("name"));
    }

    #[test]
    fn number_string_yanks_as_number_json() {
        let state = RowDetailState::open(&["count".to_string()], &["42".to_string()]);

        assert!(state.content().contains("count\n  42"));
        assert!(state.json_for_yank().contains("\"count\": 42"));
        assert!(state.content_for_yank().contains("count\n  42"));
    }

    #[test]
    fn boolean_string_yanks_as_boolean() {
        let state = RowDetailState::open(&["active".to_string()], &["true".to_string()]);

        assert!(state.content().contains("active\n  true"));
        assert!(state.json_for_yank().contains("\"active\": true"));
    }

    #[test]
    fn plain_text_displays_indented_and_yanks_as_string() {
        let state = RowDetailState::open(&["title".to_string()], &["hello world".to_string()]);

        assert!(state.content().contains("title\n  hello world"));
        assert!(state.json_for_yank().contains("\"title\": \"hello world\""));
    }

    #[test]
    fn multiline_cell_value_is_indented() {
        let state = RowDetailState::open(
            &["address".to_string()],
            &["line one\nline two".to_string()],
        );

        let content = state.content();
        assert!(content.contains("address"));
        assert!(content.contains("  line one"));
        assert!(content.contains("  line two"));
    }

    #[test]
    fn content_width_accounts_for_wide_characters_and_clamps_horizontal_scroll() {
        let mut state = RowDetailState::open(&["name".to_string()], &["日本語".to_string()]);

        assert_eq!(state.content_width(), 8);
        assert_eq!(state.max_horizontal_scroll(5), 3);

        state.scroll_right_by(usize::MAX, 5);

        assert_eq!(state.horizontal_offset(), 3);
        assert_eq!(state.line_count(), 3);

        state.close();
        assert_eq!(state.line_count(), 1);
        assert_eq!(state.content_width(), 1);
    }

    #[test]
    fn multiple_columns_build_vertical_display_and_json() {
        let state = RowDetailState::open(
            &["id".to_string(), "name".to_string()],
            &["1".to_string(), "alice".to_string()],
        );

        let content = state.content();
        assert!(content.contains("id\n  1"));
        assert!(content.contains("name\n  alice"));
        let json = state.json_for_yank();
        assert!(json.contains("\"id\": 1"));
        assert!(json.contains("\"name\": \"alice\""));

        assert_eq!(state.content_for_yank(), content);
    }

    #[test]
    fn duplicate_columns_build_ordered_json_array() {
        let state = RowDetailState::open(
            &["x".to_string(), "x".to_string(), "name".to_string()],
            &["1".to_string(), "2".to_string(), "alice".to_string()],
        );

        assert_eq!(
            state.json_for_yank(),
            "[\n  {\n    \"x\": 1\n  },\n  {\n    \"x\": 2\n  },\n  {\n    \"name\": \"alice\"\n  }\n]"
        );
    }

    #[test]
    fn typed_values_preserve_sqlite_storage_classes_in_json() {
        let state = RowDetailState::open_with_values(
            &[
                "empty".to_string(),
                "number_text".to_string(),
                "blob".to_string(),
            ],
            &[
                QueryValue::Text(String::new()),
                QueryValue::Text("42".to_string()),
                QueryValue::Blob(vec![0xAB, 0xCD]),
            ],
        );

        assert_eq!(state.line_count(), 8);
        assert_eq!(state.content_width(), "  BLOB (2 bytes) AB CD".len());

        assert_eq!(
            state.json_for_yank(),
            "{\n  \"blob\": \"X'ABCD'\",\n  \"empty\": \"\",\n  \"number_text\": \"42\"\n}"
        );
    }

    #[test]
    fn duplicate_typed_columns_preserve_values_in_order() {
        let state = RowDetailState::open_with_values(
            &[
                "x".to_string(),
                "x".to_string(),
                "payload".to_string(),
                "empty".to_string(),
            ],
            &[
                QueryValue::Text("first".to_string()),
                QueryValue::Blob(vec![0xAB]),
                QueryValue::SqlLiteral(r#"{"ok":true}"#.to_string()),
                QueryValue::Null,
            ],
        );

        assert_eq!(
            state.json_for_yank(),
            "[\n  {\n    \"x\": \"first\"\n  },\n  {\n    \"x\": \"X'AB'\"\n  },\n  {\n    \"payload\": {\n      \"ok\": true\n    }\n  },\n  {\n    \"empty\": null\n  }\n]"
        );
    }

    #[test]
    fn sql_literals_preserve_json_values_and_invalid_literals_as_strings() {
        let state = RowDetailState::open_with_values(
            &[
                "number".to_string(),
                "boolean".to_string(),
                "invalid".to_string(),
            ],
            &[
                QueryValue::SqlLiteral("42".to_string()),
                QueryValue::SqlLiteral("true".to_string()),
                QueryValue::SqlLiteral("not json".to_string()),
            ],
        );

        assert_eq!(
            state.json_for_yank(),
            "{\n  \"boolean\": true,\n  \"invalid\": \"not json\",\n  \"number\": 42\n}"
        );
    }
}
