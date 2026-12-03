use crate::model::shared::cursor::CursorMove;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Keep a character-indexed cursor visible in a terminal-cell viewport.
/// A block cursor needs a cell at the end of the input; an insert cursor may
/// sit at the right edge without consuming a cell.
pub fn input_viewport_offset(
    content: &str,
    cursor: usize,
    offset: usize,
    width: usize,
    block_cursor: bool,
) -> usize {
    input_viewport(content, cursor, offset, width, block_cursor).0
}

/// Returns the character offset and the text starting at the first visible grapheme.
pub fn input_viewport(
    content: &str,
    cursor: usize,
    offset: usize,
    width: usize,
    block_cursor: bool,
) -> (usize, &str) {
    if cursor == 0 {
        return (0, content);
    }

    let (mut start, mut byte) = grapheme_start_at(content, cursor);
    let at_cursor = &content[byte..];
    let cursor_width = if block_cursor {
        at_cursor
            .graphemes(true)
            .next()
            .map_or(1, |g| g.width().max(1))
    } else {
        0
    };
    if width == 0 || cursor_width > width {
        return (start, at_cursor);
    }

    let mut remaining = width - cursor_width;
    for (index, grapheme) in content[..byte].grapheme_indices(true).rev() {
        let cells = grapheme.width();
        if start <= offset || cells > remaining {
            break;
        }
        remaining -= cells;
        start -= grapheme.chars().count();
        byte = index;
    }
    (start, &content[byte..])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInputState {
    content: String,
    char_count: usize,
    cursor: usize,
    viewport_offset: usize,
    scalar_editing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKillDirection {
    ToLineEnd,
    ToLineStart,
    ReadlineWordEnd,
    ReadlinePreviousWhitespace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEdit {
    Insert(char),
    Backspace,
    Delete,
    Kill(TextKillDirection),
    Yank,
    MoveCursor(CursorMove),
}

/// Apply an edit to a filter and indicate whether dependent selection or
/// scroll state should be reset. Cursor-only movement keeps that state.
pub(crate) fn apply_filter_edit(
    input: &mut TextInputState,
    edit: TextEdit,
    yank_text: Option<&str>,
) -> (String, bool) {
    let resets_selection = !matches!(edit, TextEdit::MoveCursor(_));
    (input.apply_edit(edit, yank_text), resets_selection)
}

impl TextInputState {
    pub fn new(content: impl Into<String>, cursor: usize) -> Self {
        Self::with_editing_mode(content.into(), cursor, false)
    }

    pub(super) fn new_scalar(content: impl Into<String>, cursor: usize) -> Self {
        Self::with_editing_mode(content.into(), cursor, true)
    }

    fn with_editing_mode(content: String, cursor: usize, scalar_editing: bool) -> Self {
        let char_count = content.chars().count();
        let cursor = cursor.min(char_count);
        let cursor = if scalar_editing {
            cursor
        } else {
            grapheme_floor(&content, cursor)
        };
        Self {
            content,
            char_count,
            cursor,
            viewport_offset: 0,
            scalar_editing,
        }
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn viewport_offset(&self) -> usize {
        self.viewport_offset
    }

    pub fn set_cursor(&mut self, pos: usize) {
        let pos = pos.min(self.char_count);
        self.cursor = if self.scalar_editing {
            pos
        } else {
            grapheme_floor(&self.content, pos)
        };
        self.viewport_offset = 0;
    }

    pub fn insert_char(&mut self, c: char) {
        let byte_idx = char_to_byte_index(&self.content, self.cursor);
        self.content.insert(byte_idx, c);
        self.cursor += 1;
        self.char_count += 1;
        if !self.scalar_editing {
            self.cursor = grapheme_ceil(&self.content, self.cursor);
        }
    }

    pub fn insert_str(&mut self, text: &str) {
        let byte_idx = char_to_byte_index(&self.content, self.cursor);
        let inserted_chars = text.chars().count();
        self.content.insert_str(byte_idx, text);
        self.cursor += inserted_chars;
        self.char_count += inserted_chars;
        if !self.scalar_editing {
            self.cursor = grapheme_ceil(&self.content, self.cursor);
        }
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = if self.scalar_editing {
            self.cursor - 1
        } else {
            previous_grapheme(&self.content, self.cursor)
        };
        let start = char_to_byte_index(&self.content, prev);
        let end = char_to_byte_index(&self.content, self.cursor);
        self.content.drain(start..end);
        self.char_count -= self.cursor - prev;
        self.cursor = prev;
        if !self.scalar_editing {
            self.cursor = grapheme_floor(&self.content, self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.char_count {
            return;
        }
        let start = char_to_byte_index(&self.content, self.cursor);
        let next = if self.scalar_editing {
            self.cursor + 1
        } else {
            next_grapheme(&self.content, self.cursor)
        };
        let end = char_to_byte_index(&self.content, next);
        self.content.drain(start..end);
        self.char_count -= next - self.cursor;
        if !self.scalar_editing {
            self.cursor = grapheme_floor(&self.content, self.cursor);
        }
    }

    pub fn kill_to_line_end(&mut self) -> String {
        self.remove_range(self.cursor, self.char_count)
    }

    pub fn kill_to_line_start(&mut self) -> String {
        self.remove_range(0, self.cursor)
    }

    pub fn kill_next_word(&mut self) -> String {
        self.remove_range(
            self.cursor,
            readline_forward_word_end(&self.content, self.cursor),
        )
    }

    pub fn kill_previous_word(&mut self) -> String {
        self.remove_range(
            readline_previous_boundary(&self.content, self.cursor, |ch| !ch.is_whitespace()),
            self.cursor,
        )
    }

    pub fn kill(&mut self, direction: TextKillDirection) -> String {
        match direction {
            TextKillDirection::ToLineEnd => self.kill_to_line_end(),
            TextKillDirection::ToLineStart => self.kill_to_line_start(),
            TextKillDirection::ReadlineWordEnd => self.kill_next_word(),
            TextKillDirection::ReadlinePreviousWhitespace => self.kill_previous_word(),
        }
    }

    /// Returns the killed text for `TextEdit::Kill`, and an empty string otherwise.
    pub fn apply_edit(&mut self, edit: TextEdit, yank_text: Option<&str>) -> String {
        match edit {
            TextEdit::Insert(ch) => self.insert_char(ch),
            TextEdit::Backspace => self.backspace(),
            TextEdit::Delete => self.delete(),
            TextEdit::Kill(direction) => return self.kill(direction),
            TextEdit::Yank => {
                if let Some(text) = yank_text {
                    self.yank(text);
                }
            }
            TextEdit::MoveCursor(direction) => self.move_cursor(direction),
        }
        String::new()
    }

    pub fn yank(&mut self, text: &str) {
        self.insert_str(text);
    }

    pub fn move_cursor(&mut self, movement: CursorMove) {
        match movement {
            CursorMove::Left => {
                self.cursor = if self.scalar_editing {
                    self.cursor.saturating_sub(1)
                } else {
                    previous_grapheme(&self.content, self.cursor)
                };
            }
            CursorMove::Right => {
                if self.cursor < self.char_count {
                    self.cursor = if self.scalar_editing {
                        self.cursor + 1
                    } else {
                        next_grapheme(&self.content, self.cursor)
                    };
                }
            }
            CursorMove::LineStart | CursorMove::FirstLine => {
                self.cursor = 0;
            }
            CursorMove::LineEnd | CursorMove::LastLine => {
                self.cursor = self.char_count;
            }
            CursorMove::WordForward => {
                self.cursor = next_word_start(&self.content, self.cursor);
            }
            CursorMove::WordBackward => {
                self.cursor = previous_word_start(&self.content, self.cursor);
            }
            CursorMove::ReadlineWordStart => {
                self.cursor =
                    readline_previous_boundary(&self.content, self.cursor, char::is_alphanumeric);
            }
            CursorMove::ReadlineWordEnd => {
                self.cursor = readline_forward_word_end(&self.content, self.cursor);
            }
            CursorMove::Up
            | CursorMove::Down
            | CursorMove::ViewportTop
            | CursorMove::ViewportMiddle
            | CursorMove::ViewportBottom => {}
        }
        if !self.scalar_editing {
            self.cursor = match movement {
                CursorMove::WordForward | CursorMove::ReadlineWordEnd => {
                    grapheme_ceil(&self.content, self.cursor)
                }
                CursorMove::WordBackward | CursorMove::ReadlineWordStart => {
                    grapheme_floor(&self.content, self.cursor)
                }
                _ => self.cursor,
            };
        }
    }

    /// Recompute the viewport after a single-line edit using the current render width.
    pub fn edit_with_viewport<R>(
        &mut self,
        visible_width: usize,
        edit: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let result = edit(self);
        self.update_viewport(visible_width);
        result
    }

    pub fn update_viewport(&mut self, visible_width: usize) {
        if visible_width == 0 {
            self.viewport_offset = 0;
            return;
        }

        self.viewport_offset = input_viewport_offset(
            &self.content,
            self.cursor,
            self.viewport_offset,
            visible_width,
            true,
        );
    }

    pub fn set_content(&mut self, s: String) {
        let char_count = s.chars().count();
        self.content = s;
        self.char_count = char_count;
        self.cursor = char_count;
        self.viewport_offset = 0;
    }

    pub fn clear(&mut self) {
        self.content.clear();
        self.char_count = 0;
        self.cursor = 0;
        self.viewport_offset = 0;
    }

    pub fn char_count(&self) -> usize {
        self.char_count
    }

    pub(super) fn remove_range(&mut self, start: usize, end: usize) -> String {
        let start = start.min(self.char_count);
        let end = end.min(self.char_count);
        if start >= end {
            return String::new();
        }
        let (start, end) = if self.scalar_editing {
            (start, end)
        } else {
            (
                grapheme_floor(&self.content, start),
                grapheme_ceil(&self.content, end),
            )
        };

        let start_byte = char_to_byte_index(&self.content, start);
        let end_byte = char_to_byte_index(&self.content, end);
        let removed = self.content[start_byte..end_byte].to_string();
        self.content.replace_range(start_byte..end_byte, "");
        self.char_count -= end - start;
        self.cursor = if self.scalar_editing {
            start
        } else {
            grapheme_floor(&self.content, start)
        };
        self.viewport_offset = 0;
        removed
    }
}

fn grapheme_start_at(content: &str, cursor: usize) -> (usize, usize) {
    let mut chars = content.chars();
    if chars.nth(cursor).is_none() {
        return (content.chars().count(), content.len());
    }
    // The prefix includes the scalar at the cursor, so its last grapheme starts at the desired boundary.
    let end = content.len() - chars.as_str().len();
    let grapheme = content[..end]
        .graphemes(true)
        .next_back()
        .expect("prefix includes the character at the cursor");
    (cursor + 1 - grapheme.chars().count(), end - grapheme.len())
}

fn grapheme_floor(content: &str, cursor: usize) -> usize {
    grapheme_start_at(content, cursor).0
}

fn grapheme_ceil(content: &str, cursor: usize) -> usize {
    let (start, byte) = grapheme_start_at(content, cursor);
    if start == cursor {
        return start;
    }
    start
        + content[byte..]
            .graphemes(true)
            .next()
            .map_or(0, |g| g.chars().count())
}

fn previous_grapheme(content: &str, cursor: usize) -> usize {
    grapheme_floor(content, cursor.saturating_sub(1))
}

fn next_grapheme(content: &str, cursor: usize) -> usize {
    grapheme_ceil(content, cursor.saturating_add(1))
}

pub(crate) fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Keyword,
    Symbol,
}

fn classify_word_char(ch: char) -> Option<WordKind> {
    if ch.is_whitespace() {
        None
    } else if ch.is_alphanumeric() || ch == '_' {
        Some(WordKind::Keyword)
    } else {
        Some(WordKind::Symbol)
    }
}

pub(super) fn next_word_start(content: &str, cursor: usize) -> usize {
    let char_count = content.chars().count();
    if cursor >= char_count {
        return char_count;
    }

    let mut chars = content.chars().enumerate().skip(cursor);
    let Some((_, ch)) = chars.next() else {
        return char_count;
    };
    let mut idx = cursor;

    if ch.is_whitespace() {
        idx += 1;
        for (_, ch) in chars {
            if ch.is_whitespace() {
                idx += 1;
            } else {
                break;
            }
        }
        return idx;
    }

    let kind = classify_word_char(ch).expect("non-whitespace char has a kind");
    idx += 1;
    for (_, ch) in chars {
        match classify_word_char(ch) {
            Some(current) if current == kind => idx += 1,
            Some(_) => break,
            None => {
                idx += 1;
                for (_, ch) in content.chars().enumerate().skip(idx) {
                    if ch.is_whitespace() {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                break;
            }
        }
    }

    idx
}

pub(super) fn previous_word_start(content: &str, cursor: usize) -> usize {
    if cursor == 0 || content.is_empty() {
        return 0;
    }

    let target = cursor.saturating_sub(1);
    let mut current_run_start = 0;
    let mut current_run_kind = None;
    let mut last_non_whitespace_run_start = None;

    for (idx, ch) in content.chars().enumerate() {
        if idx > target {
            break;
        }
        if ch.is_whitespace() {
            current_run_kind = None;
            continue;
        }

        let kind = classify_word_char(ch).expect("non-whitespace char has a kind");
        if current_run_kind != Some(kind) {
            current_run_start = idx;
            current_run_kind = Some(kind);
        }

        last_non_whitespace_run_start = Some(current_run_start);
    }

    last_non_whitespace_run_start.unwrap_or(0)
}

pub(super) fn readline_forward_word_end(content: &str, cursor: usize) -> usize {
    let mut chars = content.chars();
    let mut idx = chars.by_ref().take(cursor).count();
    let mut after = chars.peekable();

    while after.next_if(|ch| !ch.is_alphanumeric()).is_some() {
        idx += 1;
    }
    while after.next_if(|ch| ch.is_alphanumeric()).is_some() {
        idx += 1;
    }

    idx
}

pub(super) fn readline_previous_boundary(
    content: &str,
    cursor: usize,
    in_word: fn(char) -> bool,
) -> usize {
    let mut chars = content.chars();
    let mut idx = chars.by_ref().take(cursor).count();
    let before_len = content.len() - chars.as_str().len();
    let mut before = content[..before_len].chars().rev().peekable();

    while before.next_if(|&ch| !in_word(ch)).is_some() {
        idx -= 1;
    }
    while before.next_if(|&ch| in_word(ch)).is_some() {
        idx -= 1;
    }

    idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn state_with(content: &str, cursor: usize) -> TextInputState {
        TextInputState::new(content, cursor)
    }

    fn state_with_viewport(content: &str, cursor: usize, viewport_offset: usize) -> TextInputState {
        TextInputState {
            viewport_offset,
            ..state_with(content, cursor)
        }
    }

    mod insert_char_tests {
        use super::*;

        #[test]
        fn insert_at_empty() {
            let mut s = TextInputState::default();

            s.insert_char('a');

            assert_eq!(s.content(), "a");
            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn insert_at_end() {
            let mut s = state_with("ab", 2);

            s.insert_char('c');

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn insert_at_beginning() {
            let mut s = state_with("bc", 0);

            s.insert_char('a');

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn insert_at_middle() {
            let mut s = state_with("ac", 1);

            s.insert_char('b');

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 2);
        }

        #[test]
        fn insert_multibyte() {
            let mut s = state_with("あう", 1);

            s.insert_char('い');

            assert_eq!(s.content(), "あいう");
            assert_eq!(s.cursor(), 2);
        }
    }

    mod insert_str_tests {
        use super::*;

        #[test]
        fn inserts_at_beginning() {
            let mut s = state_with("cd", 0);

            s.insert_str("ab");

            assert_eq!(s.content(), "abcd");
            assert_eq!(s.cursor(), 2);
        }

        #[test]
        fn inserts_at_middle() {
            let mut s = state_with("ad", 1);

            s.insert_str("bc");

            assert_eq!(s.content(), "abcd");
            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn inserts_multibyte() {
            let mut s = state_with("あえ", 1);

            s.insert_str("いう");

            assert_eq!(s.content(), "あいうえ");
            assert_eq!(s.cursor(), 3);
        }
    }

    mod backspace_tests {
        use super::*;

        #[test]
        fn at_start_is_noop() {
            let mut s = state_with("abc", 0);

            s.backspace();

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn at_end() {
            let mut s = state_with("abc", 3);

            s.backspace();

            assert_eq!(s.content(), "ab");
            assert_eq!(s.cursor(), 2);
        }

        #[test]
        fn at_middle() {
            let mut s = state_with("abc", 2);

            s.backspace();

            assert_eq!(s.content(), "ac");
            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn on_empty_string() {
            let mut s = TextInputState::default();

            s.backspace();

            assert_eq!(s.content(), "");
            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn multibyte() {
            let mut s = state_with("あいう", 2);

            s.backspace();

            assert_eq!(s.content(), "あう");
            assert_eq!(s.cursor(), 1);
        }
    }

    mod delete_tests {
        use super::*;

        #[test]
        fn at_end_is_noop() {
            let mut s = state_with("abc", 3);

            s.delete();

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn at_beginning() {
            let mut s = state_with("abc", 0);

            s.delete();

            assert_eq!(s.content(), "bc");
            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn at_middle() {
            let mut s = state_with("abc", 1);

            s.delete();

            assert_eq!(s.content(), "ac");
            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn on_empty_string() {
            let mut s = TextInputState::default();

            s.delete();

            assert_eq!(s.content(), "");
            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn multibyte() {
            let mut s = state_with("あいう", 1);

            s.delete();

            assert_eq!(s.content(), "あう");
            assert_eq!(s.cursor(), 1);
        }
    }

    mod move_cursor_tests {
        use super::*;

        #[test]
        fn move_left() {
            let mut s = state_with("abc", 2);

            s.move_cursor(CursorMove::Left);

            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn move_left_at_start_stays() {
            let mut s = state_with("abc", 0);

            s.move_cursor(CursorMove::Left);

            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn move_right() {
            let mut s = state_with("abc", 1);

            s.move_cursor(CursorMove::Right);

            assert_eq!(s.cursor(), 2);
        }

        #[test]
        fn move_right_at_end_stays() {
            let mut s = state_with("abc", 3);

            s.move_cursor(CursorMove::Right);

            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn move_home() {
            let mut s = state_with("abc", 2);

            s.move_cursor(CursorMove::LineStart);

            assert_eq!(s.cursor(), 0);
        }

        #[test]
        fn move_end() {
            let mut s = state_with("abc", 0);

            s.move_cursor(CursorMove::LineEnd);

            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn move_last_line_moves_to_end() {
            let mut s = state_with("abc", 0);

            s.move_cursor(CursorMove::LastLine);

            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn move_up_is_noop() {
            let mut s = state_with("abc", 1);

            s.move_cursor(CursorMove::Up);

            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn move_down_is_noop() {
            let mut s = state_with("abc", 1);

            s.move_cursor(CursorMove::Down);

            assert_eq!(s.cursor(), 1);
        }

        #[rstest]
        #[case("foo bar", 0, CursorMove::WordForward, 4)]
        #[case("foo.bar", 0, CursorMove::WordForward, 3)]
        #[case("  foo", 0, CursorMove::WordForward, 2)]
        #[case("foo  ", 0, CursorMove::WordForward, 5)]
        #[case("あいう えお", 0, CursorMove::WordForward, 4)]
        fn word_forward_boundaries(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] movement: CursorMove,
            #[case] expected: usize,
        ) {
            let mut s = state_with(content, cursor);

            s.move_cursor(movement);

            assert_eq!(s.cursor(), expected);
        }

        #[rstest]
        #[case("foo.bar baz", 0, 3)]
        #[case("foo.bar baz", 3, 7)]
        #[case("  日本語", 0, 5)]
        fn readline_word_forward_moves_to_the_end_of_the_current_or_next_alphanumeric_word(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected: usize,
        ) {
            let mut s = state_with(content, cursor);

            s.move_cursor(CursorMove::ReadlineWordEnd);

            assert_eq!(s.cursor(), expected);
        }

        #[rstest]
        #[case("foo.bar", 4, 0)]
        #[case("foo.bar", 7, 4)]
        #[case("  日本語", 5, 2)]
        fn readline_word_backward_moves_to_the_start_of_the_current_or_previous_alphanumeric_word(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected: usize,
        ) {
            let mut s = state_with(content, cursor);

            s.move_cursor(CursorMove::ReadlineWordStart);

            assert_eq!(s.cursor(), expected);
        }

        #[rstest]
        #[case("foo bar", 7, CursorMove::WordBackward, 4)]
        #[case("foo.bar", 7, CursorMove::WordBackward, 4)]
        #[case("  foo", 4, CursorMove::WordBackward, 2)]
        #[case("foo  ", 5, CursorMove::WordBackward, 0)]
        #[case("あいう えお", 6, CursorMove::WordBackward, 4)]
        fn word_backward_boundaries(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] movement: CursorMove,
            #[case] expected: usize,
        ) {
            let mut s = state_with(content, cursor);

            s.move_cursor(movement);

            assert_eq!(s.cursor(), expected);
        }
    }

    mod grapheme_editing {
        use super::*;

        #[test]
        fn combining_mark_moves_and_deletes_with_its_base() {
            let mut input = TextInputState::new("e\u{301}x", 0);
            input.move_cursor(CursorMove::Right);
            assert_eq!(input.cursor(), 2);
            input.backspace();
            assert_eq!(input.content(), "x");
            assert_eq!(input.cursor(), 0);
        }

        #[test]
        fn joined_emoji_moves_inserts_and_deletes_as_one_unit() {
            let mut input = TextInputState::new("👩‍💻x", 0);
            input.move_cursor(CursorMove::Right);
            assert_eq!(input.cursor(), 3);
            input.insert_char('!');
            assert_eq!(input.content(), "👩‍💻!x");
            input.move_cursor(CursorMove::LineStart);
            input.delete();
            assert_eq!(input.content(), "!x");
        }
    }

    mod viewport_tests {
        use super::*;

        #[test]
        fn cursor_within_viewport_no_change() {
            let mut s = state_with_viewport("abcdef", 2, 0);

            s.update_viewport(5);

            assert_eq!(s.viewport_offset(), 0);
        }

        #[test]
        fn cursor_past_right_edge_scrolls() {
            let mut s = state_with_viewport("abcdefgh", 7, 0);

            s.update_viewport(5);

            assert_eq!(s.viewport_offset(), 3);
        }

        #[test]
        fn cursor_before_viewport_scrolls_left() {
            let mut s = state_with_viewport("abcdefgh", 1, 4);

            s.update_viewport(5);

            assert_eq!(s.viewport_offset(), 1);
        }

        #[test]
        fn wide_input_keeps_end_cursor_in_the_cell_viewport() {
            let mut input = TextInputState::new("a日本", 3);
            input.update_viewport(4);
            assert_eq!(input.viewport_offset(), 2);
            input.move_cursor(CursorMove::Left);
            input.update_viewport(4);
            assert_eq!(input.viewport_offset(), 2);
        }

        #[test]
        fn joined_emoji_stays_intact_when_scrolling_and_resizing() {
            let text = "a👩‍💻b";
            assert_eq!(input_viewport_offset(text, 4, 0, 3, true), 1);
            assert_eq!(input_viewport_offset(text, 4, 2, 3, true), 1);
            assert_eq!(input_viewport_offset(text, 1, 1, 3, true), 1);
            assert_eq!(input_viewport_offset("👩‍💻", 3, 0, 3, true), 0);
        }

        #[test]
        fn keeps_the_whole_flag_when_cursor_is_inside_it() {
            let text = "先🇯🇵🇫🇷後";

            assert_eq!(input_viewport(text, 4, 0, 2, true), (3, "🇫🇷後"));
        }

        #[test]
        fn insert_cursor_can_sit_at_the_right_edge() {
            assert_eq!(input_viewport_offset("日本", 2, 0, 4, false), 0);
            assert_eq!(input_viewport_offset("日本", 2, 0, 4, true), 1);
        }

        #[test]
        fn cursor_at_end_reserves_space_for_block_cursor() {
            let mut s = state_with_viewport("abcde", 5, 0);

            s.update_viewport(5);

            // The cursor itself occupies the final cell.
            assert_eq!(s.viewport_offset(), 1);
        }

        #[test]
        fn zero_visible_width() {
            let mut s = state_with_viewport("abc", 1, 2);

            s.update_viewport(0);

            assert_eq!(s.viewport_offset(), 0);
        }

        #[test]
        fn cursor_on_last_char_no_extra_reserve() {
            let mut s = state_with_viewport("abcde", 4, 0);

            s.update_viewport(5);

            // cursor(4) is on last char (not at end), effective_width = 5
            // cursor(4) < viewport(0) + effective(5), no scroll needed
            assert_eq!(s.viewport_offset(), 0);
        }
    }

    mod set_content_and_clear {
        use super::*;

        #[test]
        fn set_content_resets_viewport() {
            let mut s = state_with_viewport("old", 2, 5);

            s.set_content("new value".to_string());

            assert_eq!(s.viewport_offset(), 0);
            assert_eq!(s.content(), "new value");
            assert_eq!(s.cursor(), 9);
        }

        #[test]
        fn set_content_multibyte() {
            let mut s = TextInputState::default();

            s.set_content("日本語".to_string());

            assert_eq!(s.cursor(), 3);
        }

        #[test]
        fn clear_resets_all() {
            let mut s = state_with_viewport("hello", 3, 2);

            s.clear();

            assert_eq!(s.content(), "");
            assert_eq!(s.cursor(), 0);
            assert_eq!(s.viewport_offset(), 0);
        }
    }

    mod char_count_tests {
        use super::*;

        #[test]
        fn ascii_string() {
            let s = state_with("hello", 0);

            assert_eq!(s.char_count(), 5);
        }

        #[test]
        fn multibyte_string() {
            let s = state_with("日本語", 0);

            assert_eq!(s.char_count(), 3);
        }

        #[test]
        fn empty_string_has_zero_chars() {
            let s = TextInputState::default();

            assert_eq!(s.char_count(), 0);
        }

        #[test]
        fn mixed_ascii_and_multibyte() {
            let s = state_with("a日b本c", 0);

            assert_eq!(s.char_count(), 5);
        }

        #[test]
        fn mutations_keep_cached_char_count_in_sync() {
            let mut s = state_with("ab", 2);

            s.insert_char('日');
            assert_eq!(s.char_count(), 3);

            s.insert_str("本語");
            assert_eq!(s.char_count(), 5);

            s.backspace();
            assert_eq!(s.char_count(), 4);

            s.set_cursor(1);
            s.delete();
            assert_eq!(s.char_count(), 3);

            s.set_content("xyz".to_string());
            assert_eq!(s.char_count(), 3);

            s.clear();
            assert_eq!(s.char_count(), 0);
        }
    }

    mod constructor_tests {
        use super::*;

        #[test]
        fn new_clamps_cursor_to_char_count() {
            let s = TextInputState::new("abc", 100);

            assert_eq!(s.cursor(), 3);
            assert_eq!(s.viewport_offset(), 0);
        }

        #[test]
        fn new_accepts_valid_cursor() {
            let s = TextInputState::new("abc", 1);

            assert_eq!(s.content(), "abc");
            assert_eq!(s.cursor(), 1);
        }

        #[test]
        fn with_viewport_clamps_cursor() {
            let s = state_with_viewport("ab", 10, 5);

            assert_eq!(s.cursor(), 2);
            assert_eq!(s.viewport_offset(), 5);
        }

        #[test]
        fn set_cursor_clamps_and_resets_viewport() {
            let mut s = state_with_viewport("abcde", 3, 2);

            s.set_cursor(100);

            assert_eq!(s.cursor(), 5);
            assert_eq!(s.viewport_offset(), 0);
        }

        #[test]
        fn set_cursor_valid_position() {
            let mut s = state_with_viewport("abcde", 4, 2);

            s.set_cursor(1);

            assert_eq!(s.cursor(), 1);
            assert_eq!(s.viewport_offset(), 0);
        }
    }

    mod kill {
        use super::*;

        #[rstest]
        #[case("foo.bar", 7, "foo.bar", "")]
        #[case("alpha 日本語", 9, "日本語", "alpha ")]
        #[case("foo bar", 7, "bar", "foo ")]
        #[case("foo ", 4, "foo ", "")]
        fn previous_word_kills_to_the_previous_whitespace_boundary(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected_killed: &str,
            #[case] expected_content: &str,
        ) {
            let mut input = TextInputState::new(content, cursor);

            let killed = input.kill_previous_word();

            assert_eq!(killed, expected_killed);
            assert_eq!(input.content(), expected_content);
            assert_eq!(input.cursor(), expected_content.chars().count());
        }

        #[rstest]
        #[case("foo.bar  baz", 0, "foo", ".bar  baz")]
        #[case("foo  日本語", 3, "  日本語", "foo")]
        fn next_word_kills_through_the_end_of_a_whitespace_delimited_word(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected_killed: &str,
            #[case] expected_content: &str,
        ) {
            let mut input = TextInputState::new(content, cursor);

            let killed = input.kill_next_word();

            assert_eq!(killed, expected_killed);
            assert_eq!(input.content(), expected_content);
            assert_eq!(input.cursor(), cursor.min(expected_content.chars().count()));
        }
    }

    mod readline_boundary_tests {
        use super::*;

        #[rstest]
        #[case("", 0, 0)]
        #[case("foo", 3, 3)]
        #[case("foo", 10, 3)]
        #[case("foo bar", 1, 3)]
        #[case("foo_bar", 0, 3)]
        #[case("foo_bar", 3, 7)]
        #[case("--  x", 0, 5)]
        #[case("café 🍣 ok", 0, 4)]
        #[case("café 🍣 ok", 4, 9)]
        #[case("a\n\tb", 1, 4)]
        fn forward_word_end(#[case] content: &str, #[case] cursor: usize, #[case] expected: usize) {
            assert_eq!(readline_forward_word_end(content, cursor), expected);
        }

        #[rstest]
        #[case("", 0, 0)]
        #[case("foo", 0, 0)]
        #[case("foo", 10, 0)]
        #[case("foo bar", 6, 4)]
        #[case("foo_bar", 7, 4)]
        #[case("foo_bar", 4, 0)]
        #[case("x  --", 5, 0)]
        #[case("ok 🍣 café", 9, 5)]
        #[case("ok 🍣 café", 5, 0)]
        #[case("a\n\tb", 3, 0)]
        fn previous_word_start(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected: usize,
        ) {
            assert_eq!(
                readline_previous_boundary(content, cursor, char::is_alphanumeric),
                expected
            );
        }

        #[rstest]
        #[case("", 0, 0)]
        #[case("foo.bar", 10, 0)]
        #[case("foo  ", 5, 0)]
        #[case("foo bar", 5, 4)]
        #[case("one   two", 6, 0)]
        #[case("a b.c_d", 7, 2)]
        #[case("a\tb\nc", 5, 4)]
        #[case("x\u{3000}🍣🍣", 4, 2)]
        fn previous_whitespace_boundary(
            #[case] content: &str,
            #[case] cursor: usize,
            #[case] expected: usize,
        ) {
            assert_eq!(
                readline_previous_boundary(content, cursor, |ch| !ch.is_whitespace()),
                expected
            );
        }
    }
}
