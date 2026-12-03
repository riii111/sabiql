use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::policy::sql::lexer::{SqlLexer, SqlSyntaxToken, SqlSyntaxTokenKind};
use crate::domain::DatabaseType;
use crate::theme::ThemePalette;

pub(crate) fn highlight_sql(
    text: &str,
    database_type: DatabaseType,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    highlight_sql_spans(text, database_type, theme)
        .into_iter()
        .map(Line::from)
        .collect()
}

pub(crate) fn highlight_sql_spans(
    text: &str,
    database_type: DatabaseType,
    theme: &ThemePalette,
) -> Vec<Vec<Span<'static>>> {
    let tokens = SqlLexer::new(database_type).tokenize_for_highlighting(text);
    into_owned_spans(highlight_sql_spans_from_tokens(text, &tokens, theme))
}

fn into_owned_spans(lines: Vec<Vec<Span<'_>>>) -> Vec<Vec<Span<'static>>> {
    lines
        .into_iter()
        .map(|line| {
            line.into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect()
        })
        .collect()
}

pub(crate) fn highlight_sql_spans_from_tokens<'a>(
    text: &'a str,
    tokens: &[SqlSyntaxToken],
    theme: &ThemePalette,
) -> Vec<Vec<Span<'a>>> {
    highlight_sql_viewport_spans(text, tokens, 0, text.lines().count(), theme)
}

pub(crate) fn highlight_sql_viewport_spans<'a>(
    text: &'a str,
    tokens: &[SqlSyntaxToken],
    first_line: usize,
    line_count: usize,
    theme: &ThemePalette,
) -> Vec<Vec<Span<'a>>> {
    if text.is_empty() || line_count == 0 {
        return vec![];
    }

    let mut line_starts = vec![0];
    for (byte, _) in text.match_indices('\n') {
        line_starts.push(byte + 1);
    }
    highlight_sql_viewport_spans_at(text, tokens, &line_starts, first_line, line_count, theme)
}

pub(crate) fn highlight_sql_viewport_spans_at<'a>(
    text: &'a str,
    tokens: &[SqlSyntaxToken],
    line_starts: &[usize],
    first_line: usize,
    line_count: usize,
    theme: &ThemePalette,
) -> Vec<Vec<Span<'a>>> {
    if text.is_empty() || line_count == 0 {
        return vec![];
    }

    let source_line_count = line_starts.len() - usize::from(text.ends_with('\n'));
    let visible_line_count = source_line_count.saturating_sub(first_line).min(line_count);
    let mut lines = Vec::with_capacity(visible_line_count);
    for row in first_line..first_line + visible_line_count {
        let byte_start = line_starts[row];
        let byte_end = line_starts
            .get(row + 1)
            .map_or(text.len(), |next_start| next_start - 1);
        lines.push(highlight_sql_line(
            text, tokens, byte_start, byte_end, theme,
        ));
    }
    lines
}

fn highlight_sql_line<'a>(
    text: &'a str,
    tokens: &[SqlSyntaxToken],
    byte_start: usize,
    byte_end: usize,
    theme: &ThemePalette,
) -> Vec<Span<'a>> {
    let text_style = Style::default().fg(theme.component.syntax.sql_text);
    let mut spans = Vec::new();
    let mut rendered_byte_end = byte_start;
    let first_token = tokens.partition_point(|token| token.end_byte <= byte_start);

    for token in &tokens[first_token..] {
        if token.start_byte >= byte_end {
            break;
        }

        let token_start = token.start_byte.max(rendered_byte_end);
        let token_end = token.end_byte.min(byte_end);
        if rendered_byte_end < token_start {
            spans.push(Span::styled(
                &text[rendered_byte_end..token_start],
                text_style,
            ));
        }
        if token_start < token_end {
            spans.push(Span::styled(
                &text[token_start..token_end],
                token_style(token.kind, theme),
            ));
            rendered_byte_end = token_end;
        }
    }

    if rendered_byte_end < byte_end {
        spans.push(Span::styled(&text[rendered_byte_end..byte_end], text_style));
    }

    spans
}

fn token_style(kind: SqlSyntaxTokenKind, theme: &ThemePalette) -> Style {
    match kind {
        SqlSyntaxTokenKind::Keyword => Style::default()
            .fg(theme.component.syntax.sql_keyword)
            .add_modifier(Modifier::BOLD),
        SqlSyntaxTokenKind::String => Style::default().fg(theme.component.syntax.sql_string),
        SqlSyntaxTokenKind::Number => Style::default().fg(theme.component.syntax.sql_number),
        SqlSyntaxTokenKind::Comment => Style::default().fg(theme.component.syntax.sql_comment),
        SqlSyntaxTokenKind::Operator => Style::default().fg(theme.component.syntax.sql_operator),
        SqlSyntaxTokenKind::Text => Style::default().fg(theme.component.syntax.sql_text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::atoms::{CursorKind, insert_cursor_span_with_kind};
    use crate::theme::{
        ComponentTokens, CursorTokens, DEFAULT_THEME, SemanticTokens, SyntaxTokens,
    };

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    fn line_spans_with_cursor(
        text: &str,
        cursor_row: usize,
        cursor_col: usize,
        kind: CursorKind,
    ) -> Vec<Span<'static>> {
        let mut lines = highlight_sql_spans(text, DatabaseType::PostgreSQL, &DEFAULT_THEME);
        let line = lines
            .get_mut(cursor_row)
            .expect("cursor test should target an existing line");
        let spans = std::mem::take(line);
        insert_cursor_span_with_kind(spans, cursor_col, kind, &DEFAULT_THEME)
    }

    #[test]
    fn highlight_sql_splits_multiline_comment_across_lines() {
        let lines = highlight_sql(
            "SELECT 1 /* hello\nworld */",
            DatabaseType::PostgreSQL,
            &DEFAULT_THEME,
        );

        assert_eq!(lines.len(), 2);
        assert_eq!(line_text(&lines[0]), "SELECT 1 /* hello");
        assert_eq!(line_text(&lines[1]), "world */");
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.style.fg == Some(DEFAULT_THEME.component.syntax.sql_comment))
        );
        assert!(
            lines[1]
                .spans
                .iter()
                .any(|span| span.style.fg == Some(DEFAULT_THEME.component.syntax.sql_comment))
        );
    }

    #[test]
    fn highlight_sql_marks_token_types_with_expected_colors() {
        let lines = highlight_sql(
            "SELECT 'x', 42 -- note",
            DatabaseType::PostgreSQL,
            &DEFAULT_THEME,
        );
        let spans = &lines[0].spans;

        assert_eq!(
            spans[0].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_keyword)
        );
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(
            spans[2].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_string)
        );
        assert_eq!(
            spans[5].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_number)
        );
        assert_eq!(
            spans[7].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_comment)
        );
    }

    #[test]
    fn highlight_sql_with_cursor_preserves_neighbor_styles() {
        let spans = line_spans_with_cursor("SELECT 'x'", 0, 8, CursorKind::Block);

        assert_eq!(
            spans[0].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_keyword)
        );
        assert_eq!(
            spans[2].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_string)
        );
        assert_eq!(spans[3].style.bg, Some(DEFAULT_THEME.semantic.cursor.bg));
        assert_eq!(
            spans[3].style.fg,
            Some(DEFAULT_THEME.semantic.cursor.text_fg)
        );
        assert_eq!(
            spans[4].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_string)
        );
    }

    #[test]
    fn highlight_sql_with_insert_cursor_preserves_token_text() {
        let spans = line_spans_with_cursor("SELECT 'x'", 0, 7, CursorKind::Insert);

        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            "SELECT 'x'"
        );
        assert!(
            spans
                .iter()
                .all(|span| span.content.as_ref() != CursorKind::Insert.glyph())
        );
    }

    #[test]
    fn highlight_sql_with_cursor_on_empty_middle_line_adds_cursor_cell() {
        let lines = highlight_sql(
            "SELECT 1\n\nFROM users",
            DatabaseType::PostgreSQL,
            &DEFAULT_THEME,
        );
        let spans = line_spans_with_cursor("SELECT 1\n\nFROM users", 1, 0, CursorKind::Block);

        assert_eq!(lines.len(), 3);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            " "
        );
        assert_eq!(spans[0].style.bg, Some(DEFAULT_THEME.semantic.cursor.bg));
    }

    #[test]
    fn highlight_sql_with_cursor_at_line_end_appends_cursor_cell() {
        let spans = line_spans_with_cursor("SELECT", 0, 6, CursorKind::Block);

        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            "SELECT "
        );
        assert_eq!(
            spans.last().unwrap().style.bg,
            Some(DEFAULT_THEME.semantic.cursor.bg)
        );
        assert_eq!(
            spans[0].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_keyword)
        );
    }

    #[test]
    fn highlight_sql_with_cursor_marks_double_quote_at_token_start() {
        let spans = line_spans_with_cursor(r#"SET "email" = 0"#, 0, 4, CursorKind::Block);

        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            r#"SET "email" = 0"#
        );
        assert_eq!(spans[2].content.as_ref(), "\"");
        assert_eq!(spans[2].style.bg, Some(DEFAULT_THEME.semantic.cursor.bg));
        assert_eq!(spans[3].content.as_ref(), "email\"");
    }

    #[test]
    fn highlight_sql_with_cursor_marks_number_at_token_start() {
        let spans = line_spans_with_cursor(r#"SET "email" = 0"#, 0, 14, CursorKind::Block);

        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            r#"SET "email" = 0"#
        );
        let number_span = spans
            .iter()
            .find(|span| span.content.as_ref() == "0")
            .expect("number token should be present");
        assert_eq!(number_span.style.bg, Some(DEFAULT_THEME.semantic.cursor.bg));
    }

    #[test]
    fn highlight_sql_honors_injected_theme_colors() {
        let custom_theme = ThemePalette {
            component: ComponentTokens {
                syntax: SyntaxTokens {
                    sql_keyword: ratatui::style::Color::Rgb(0x12, 0x34, 0x56),
                    ..DEFAULT_THEME.component.syntax
                },
                ..DEFAULT_THEME.component
            },
            ..DEFAULT_THEME
        };

        let highlighted = highlight_sql("SELECT", DatabaseType::PostgreSQL, &custom_theme);

        assert_eq!(
            highlighted[0].spans[0].style.fg,
            Some(custom_theme.component.syntax.sql_keyword)
        );
    }

    #[test]
    fn highlight_sql_with_insert_cursor_preserves_injected_token_style() {
        let custom_theme = ThemePalette {
            semantic: SemanticTokens {
                cursor: CursorTokens {
                    fg: ratatui::style::Color::Rgb(0xfe, 0xdc, 0xba),
                    ..DEFAULT_THEME.semantic.cursor
                },
                ..DEFAULT_THEME.semantic
            },
            ..DEFAULT_THEME
        };

        let mut lines = highlight_sql_spans("SELECT", DatabaseType::PostgreSQL, &custom_theme);
        let spans = std::mem::take(
            lines
                .get_mut(0)
                .expect("insert cursor theme test should target an existing line"),
        );
        let highlighted_with_cursor =
            insert_cursor_span_with_kind(spans, 0, CursorKind::Insert, &custom_theme);

        assert_eq!(
            highlighted_with_cursor[0].style.fg,
            Some(custom_theme.component.syntax.sql_keyword)
        );
    }

    #[test]
    fn highlight_sql_uses_mysql_comments_and_keywords() {
        let lines = highlight_sql(
            "DESCRIBE users # MySQL comment",
            DatabaseType::MySQL,
            &DEFAULT_THEME,
        );
        let spans = &lines[0].spans;

        assert_eq!(
            spans[0].style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_keyword)
        );
        assert_eq!(
            spans
                .iter()
                .find(|span| span.content.as_ref().starts_with('#'))
                .expect("MySQL hash comment should be highlighted")
                .style
                .fg,
            Some(DEFAULT_THEME.component.syntax.sql_comment)
        );

        let backtick_lines = highlight_sql("SELECT `select`", DatabaseType::MySQL, &DEFAULT_THEME);
        let backtick_span = backtick_lines[0]
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "`select`")
            .expect("MySQL backtick identifier should remain one span");
        assert_eq!(
            backtick_span.style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_text)
        );
        assert!(!backtick_span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn highlight_sql_keeps_mysql_backslash_string_and_non_comment_dash_dashes() {
        let lines = highlight_sql(
            r"SELECT 'it\'s' AS label, 1--1 FROM users",
            DatabaseType::MySQL,
            &DEFAULT_THEME,
        );
        let spans = &lines[0].spans;

        let string_span = spans
            .iter()
            .find(|span| span.content.as_ref() == "'it\\'s'")
            .expect("MySQL backslash-escaped string should remain one span");
        assert_eq!(
            string_span.style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_string)
        );
        let from_span = spans
            .iter()
            .find(|span| span.content.as_ref() == "FROM")
            .expect("FROM after non-comment -- should remain visible");
        assert_eq!(
            from_span.style.fg,
            Some(DEFAULT_THEME.component.syntax.sql_keyword)
        );
        assert!(!spans.iter().any(|span| {
            span.content.as_ref().contains("FROM")
                && span.style.fg == Some(DEFAULT_THEME.component.syntax.sql_comment)
        }));
    }

    #[test]
    fn highlight_sql_preserves_postgresql_quotes() {
        let lines = highlight_sql(
            r#"SELECT "user" AS name, $$body$$"#,
            DatabaseType::PostgreSQL,
            &DEFAULT_THEME,
        );
        let spans = &lines[0].spans;

        assert_eq!(
            spans
                .iter()
                .find(|span| span.content.as_ref() == "$$body$$")
                .expect("dollar quote should be highlighted")
                .style
                .fg,
            Some(DEFAULT_THEME.component.syntax.sql_string)
        );
        assert_eq!(
            spans
                .iter()
                .find(|span| span.content.as_ref() == "\"user\"")
                .expect("double-quoted identifier should remain present")
                .style
                .fg,
            Some(DEFAULT_THEME.component.syntax.sql_text)
        );
    }

    #[test]
    fn highlight_sql_keeps_sqlite_display_postgresql_compatible_where_mysql_differs() {
        let text = "SELECT `select` FROM users # note";
        let sqlite = highlight_sql_spans(text, DatabaseType::SQLite, &DEFAULT_THEME);

        assert_eq!(
            sqlite,
            highlight_sql_spans(text, DatabaseType::PostgreSQL, &DEFAULT_THEME)
        );
        assert_ne!(
            sqlite,
            highlight_sql_spans(text, DatabaseType::MySQL, &DEFAULT_THEME)
        );
    }
}
