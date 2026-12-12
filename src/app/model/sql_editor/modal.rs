use std::cell::RefCell;
use std::time::Instant;

use crate::domain::{CommandTag, DatabaseDiagnostic, DatabaseType};
use crate::model::shared::multi_line_input::MultiLineInputState;
use crate::model::shared::text_input::TextInputState;
use crate::policy::sql::lexer::{SqlLexer, SqlSyntaxToken};
use crate::policy::write::sql_risk::{AcknowledgeReason, ConfirmationReason};
use crate::policy::write::write_guardrails::AdhocRiskDecision;

use super::completion::{CompletionCandidate, CompletionState};

#[derive(Debug, Clone)]
struct SqlHighlightTokenCache {
    content_revision: u64,
    database_type: DatabaseType,
    tokens: Vec<SqlSyntaxToken>,
    line_starts: Vec<usize>,
    max_line_bytes: usize,
    contains_control: bool,
}

// Sized so that prompt + input + checkmark fits within the 80-col modal inner width (~62 cols).
pub const HIGH_RISK_INPUT_VISIBLE_WIDTH: usize = 30;
pub const SQL_MODAL_HEIGHT_PERCENT: u16 = 60;
// border top/bottom (2) + separator (1) + status row (1)
pub const SQL_MODAL_CHROME_LINES: usize = 4;
pub const SQL_MODAL_VISIBLE_ROWS_FALLBACK: usize = 8;

pub fn sql_modal_visible_rows(terminal_height: u16) -> usize {
    if terminal_height == 0 {
        return SQL_MODAL_VISIBLE_ROWS_FALLBACK;
    }

    (terminal_height as usize * SQL_MODAL_HEIGHT_PERCENT as usize / 100)
        .saturating_sub(SQL_MODAL_CHROME_LINES)
        .max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlModalTab {
    #[default]
    Sql,
    Plan,
    Compare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdhocSuccessSnapshot {
    pub command_tag: Option<CommandTag>,
    pub row_count: usize,
    pub execution_time_ms: u64,
    pub mysql_diagnostics: Vec<DatabaseDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SqlModalStatus {
    #[default]
    Normal,
    Editing,
    // HIGH risk confirmation requiring the user to type the target object name.
    // When no target name can be extracted, ConfirmingRisk is used instead.
    ConfirmingHigh {
        decision: AdhocRiskDecision,
        input: TextInputState,
        target_name: String,
    },
    ConfirmingAnalyzeHigh {
        query: String,
        input: TextInputState,
        target_name: String,
    },
    ConfirmingRisk {
        reason: AcknowledgeReason,
        label: String,
    },
    ConfirmingAnalyzeRisk {
        query: String,
        reason: AcknowledgeReason,
    },
    Running,
    Success(AdhocSuccessSnapshot),
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct SqlModalContext {
    pub(crate) editor: MultiLineInputState,
    pub(crate) status: SqlModalStatus,
    pub(crate) completion: CompletionState,
    pub(crate) completion_debounce: Option<Instant>,
    confirmation_reason: ConfirmationReason,
    confirmation_executes_analyze: bool,
    active_tab: SqlModalTab,
    highlight_tokens: RefCell<Option<SqlHighlightTokenCache>>,
}

impl SqlModalContext {
    pub fn confirmation_reason(&self) -> ConfirmationReason {
        self.confirmation_reason
    }

    pub fn confirmation_executes_analyze(&self) -> bool {
        self.confirmation_executes_analyze
    }

    pub fn set_confirmation_reason(&mut self, reason: ConfirmationReason, executes_analyze: bool) {
        self.confirmation_reason = reason;
        self.confirmation_executes_analyze = executes_analyze;
    }
    pub fn editor(&self) -> &MultiLineInputState {
        &self.editor
    }

    pub fn with_highlight_tokens<R>(
        &self,
        database_type: DatabaseType,
        render: impl FnOnce(&[SqlSyntaxToken], &[usize], usize, bool) -> R,
    ) -> R {
        let content_revision = self.editor.content_revision();
        let mut cache = self.highlight_tokens.borrow_mut();
        if cache.as_ref().is_none_or(|cached| {
            cached.content_revision != content_revision || cached.database_type != database_type
        }) {
            let content = self.editor.content();
            let tokens = SqlLexer::new(database_type).tokenize_for_highlighting(content);
            let mut line_starts = vec![0];
            for (byte, _) in content.match_indices('\n') {
                line_starts.push(byte + 1);
            }
            *cache = Some(SqlHighlightTokenCache {
                content_revision,
                database_type,
                tokens,
                line_starts,
                max_line_bytes: content.split('\n').map(str::len).max().unwrap_or(0),
                contains_control: content.chars().any(|ch| ch != '\n' && ch.is_control()),
            });
        }

        let cached = cache
            .as_ref()
            .expect("SQL highlight cache should be populated");
        render(
            &cached.tokens,
            &cached.line_starts,
            cached.max_line_bytes,
            cached.contains_control,
        )
    }

    #[cfg(feature = "test-support")]
    pub fn editor_mut_for_input(&mut self) -> &mut MultiLineInputState {
        &mut self.editor
    }

    // ── Adhoc status ────────────────────────────────────────────────

    pub fn begin_adhoc_running(&mut self) {
        self.status = SqlModalStatus::Running;
        self.dismiss_completion();
    }

    pub fn finish_adhoc_error(&mut self, error: String) {
        self.status = SqlModalStatus::Error(error);
    }

    pub fn finish_adhoc_success(&mut self, snapshot: AdhocSuccessSnapshot) {
        self.status = SqlModalStatus::Success(snapshot);
    }

    pub fn begin_confirming_high(&mut self, decision: AdhocRiskDecision, target_name: String) {
        self.status = SqlModalStatus::ConfirmingHigh {
            decision,
            input: TextInputState::default(),
            target_name,
        };
        self.dismiss_completion();
    }

    pub fn begin_confirming_analyze_high(&mut self, query: String, target_name: String) {
        self.status = SqlModalStatus::ConfirmingAnalyzeHigh {
            query,
            input: TextInputState::default(),
            target_name,
        };
        self.active_tab = SqlModalTab::Plan;
        self.dismiss_completion();
    }

    pub fn begin_confirming_risk(&mut self, reason: AcknowledgeReason, label: String) {
        self.status = SqlModalStatus::ConfirmingRisk { reason, label };
        self.dismiss_completion();
    }

    pub fn begin_confirming_analyze_risk(&mut self, query: String, reason: AcknowledgeReason) {
        self.status = SqlModalStatus::ConfirmingAnalyzeRisk { query, reason };
        self.active_tab = SqlModalTab::Plan;
        self.dismiss_completion();
    }

    pub fn cancel_confirmation(&mut self) {
        if matches!(
            self.status,
            SqlModalStatus::ConfirmingHigh { .. }
                | SqlModalStatus::ConfirmingAnalyzeHigh { .. }
                | SqlModalStatus::ConfirmingRisk { .. }
                | SqlModalStatus::ConfirmingAnalyzeRisk { .. }
        ) {
            self.status = SqlModalStatus::Normal;
        }
    }

    pub fn status(&self) -> &SqlModalStatus {
        &self.status
    }

    pub fn active_tab(&self) -> SqlModalTab {
        self.active_tab
    }

    pub fn set_active_tab(&mut self, tab: SqlModalTab) {
        self.active_tab = tab;
    }

    pub fn open_sql_tab(&mut self) {
        self.status = SqlModalStatus::Normal;
        self.active_tab = SqlModalTab::Sql;
        self.reset_completion();
    }

    pub fn cleanup_on_close(&mut self) {
        self.dismiss_completion();
    }

    pub fn enter_editing(&mut self) {
        self.status = SqlModalStatus::Editing;
    }

    pub fn enter_normal(&mut self) {
        self.status = SqlModalStatus::Normal;
        self.dismiss_completion();
    }

    pub fn load_query_from_history(&mut self, query: String) {
        self.editor.set_content(query);
        self.open_sql_tab();
    }

    pub fn load_query_for_editing(&mut self, query: String) {
        self.editor.set_content(query);
        self.status = SqlModalStatus::Editing;
        self.active_tab = SqlModalTab::Sql;
        self.reset_completion();
    }

    pub fn completion(&self) -> &CompletionState {
        &self.completion
    }

    pub fn completion_debounce(&self) -> Option<Instant> {
        self.completion_debounce
    }

    pub fn schedule_completion(&mut self, debounce_until: Instant) {
        self.completion_debounce = Some(debounce_until);
    }

    pub fn schedule_completion_after_dismiss(&mut self, debounce_until: Instant) {
        self.completion.visible = false;
        self.schedule_completion(debounce_until);
    }

    pub fn consume_completion_debounce(&mut self) -> Option<Instant> {
        self.completion_debounce.take()
    }

    pub fn dismiss_completion(&mut self) {
        self.completion.visible = false;
        self.completion_debounce = None;
    }

    pub fn reset_completion(&mut self) {
        self.completion.visible = false;
        self.completion.candidates.clear();
        self.completion.selected_index = 0;
        self.completion_debounce = None;
    }

    pub fn apply_completion_update(
        &mut self,
        candidates: &[CompletionCandidate],
        trigger_position: usize,
        visible: bool,
    ) {
        self.completion.candidates.clear();
        self.completion.candidates.extend_from_slice(candidates);
        self.completion.trigger_position = trigger_position;
        self.completion.visible = visible;
        self.completion.selected_index = 0;
    }

    pub fn completion_next(&mut self) {
        if self.completion.candidates.is_empty() {
            return;
        }
        let max = self.completion.candidates.len() - 1;
        self.completion.selected_index = if self.completion.selected_index >= max {
            0
        } else {
            self.completion.selected_index + 1
        };
    }

    pub fn completion_prev(&mut self) {
        if self.completion.candidates.is_empty() {
            return;
        }
        let max = self.completion.candidates.len() - 1;
        self.completion.selected_index = if self.completion.selected_index == 0 {
            max
        } else {
            self.completion.selected_index - 1
        };
    }

    pub fn selected_completion_replacement(&self) -> Option<(usize, String)> {
        if !self.completion.visible || self.completion.candidates.is_empty() {
            return None;
        }
        self.completion
            .candidates
            .get(self.completion.selected_index)
            .map(|candidate| (self.completion.trigger_position, candidate.text.clone()))
    }

    pub fn accept_selected_completion(&mut self, visible_rows: usize) {
        let Some((trigger_pos, replacement)) = self.selected_completion_replacement() else {
            return;
        };
        if self.editor.cursor() < trigger_pos {
            self.dismiss_completion();
            return;
        }

        let start_byte = self.editor.char_to_byte_index(trigger_pos);
        let end_byte = self.editor.char_to_byte_index(self.editor.cursor());
        let mut content = self.editor.content().to_string();
        content.drain(start_byte..end_byte);
        content.insert_str(start_byte, &replacement);
        let new_cursor = trigger_pos + replacement.chars().count();
        self.editor.set_content_with_cursor(content, new_cursor);
        self.editor.update_scroll(visible_rows);
        self.dismiss_completion();
    }

    pub fn confirming_high_input_mut(&mut self) -> Option<&mut TextInputState> {
        if let SqlModalStatus::ConfirmingHigh { ref mut input, .. } = self.status {
            Some(input)
        } else {
            None
        }
    }

    pub fn confirming_analyze_high_input_mut(&mut self) -> Option<&mut TextInputState> {
        if let SqlModalStatus::ConfirmingAnalyzeHigh { ref mut input, .. } = self.status {
            Some(input)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::shared::cursor::CursorMove;
    use crate::model::sql_editor::completion::{CompletionCandidate, CompletionKind};
    use crate::policy::sql::lexer::SqlSyntaxTokenKind;

    fn candidate(text: &str) -> CompletionCandidate {
        CompletionCandidate {
            text: text.to_string(),
            kind: CompletionKind::Keyword,
            score: 1,
        }
    }

    #[test]
    fn highlight_tokens_reuse_cursor_moves_and_refresh_after_content_or_dialect_changes() {
        let mut ctx = SqlModalContext::default();
        ctx.editor.set_content("SELECT 1 # note".to_string());

        let postgres_ptr =
            ctx.with_highlight_tokens(DatabaseType::PostgreSQL, |tokens, _, _, _| tokens.as_ptr());
        ctx.editor.move_cursor(CursorMove::Left);
        let moved_ptr =
            ctx.with_highlight_tokens(DatabaseType::PostgreSQL, |tokens, _, _, _| tokens.as_ptr());
        assert_eq!(postgres_ptr, moved_ptr);

        let mysql_tokens = ctx.with_highlight_tokens(DatabaseType::MySQL, |tokens, _, _, _| {
            tokens
                .iter()
                .find(|token| token.start_byte == 9)
                .expect("hash token should be present")
                .kind
        });
        assert_eq!(mysql_tokens, SqlSyntaxTokenKind::Comment);

        ctx.editor.set_cursor(ctx.editor.char_count());
        ctx.editor.insert_char('x');
        let comment_range = ctx.with_highlight_tokens(DatabaseType::MySQL, |tokens, _, _, _| {
            let token = tokens
                .iter()
                .find(|token| token.start_byte == 9)
                .expect("updated hash comment should be present");
            (token.start_byte, token.end_byte)
        });
        assert_eq!(
            &ctx.editor.content()[comment_range.0..comment_range.1],
            "# notex"
        );
    }

    mod confirmation {
        use super::*;
        use crate::policy::write::write_guardrails::RiskLevel;

        #[test]
        fn cancel_only_resets_confirmation_status() {
            let mut ctx = SqlModalContext::default();
            ctx.cancel_confirmation();
            assert_eq!(ctx.status, SqlModalStatus::Normal);

            ctx.begin_adhoc_running();
            ctx.cancel_confirmation();
            assert_eq!(ctx.status, SqlModalStatus::Running);

            ctx.begin_confirming_high(
                AdhocRiskDecision {
                    risk_level: RiskLevel::High,
                    label: "DROP",
                },
                "users".to_string(),
            );
            ctx.cancel_confirmation();
            assert_eq!(ctx.status, SqlModalStatus::Normal);
        }

        #[test]
        fn begin_confirming_risk_sets_status_and_dismisses_completion() {
            let mut ctx = SqlModalContext::default();
            ctx.completion.visible = true;

            ctx.begin_confirming_risk(AcknowledgeReason::UnknownRisk, "DO".to_string());

            assert!(matches!(
                ctx.status,
                SqlModalStatus::ConfirmingRisk {
                    reason: AcknowledgeReason::UnknownRisk,
                    ref label,
                } if label == "DO"
            ));
            assert!(!ctx.completion.visible);
        }

        #[test]
        fn begin_confirming_analyze_risk_switches_to_plan_tab() {
            let mut ctx = SqlModalContext::default();

            ctx.begin_confirming_analyze_risk(
                "MERGE INTO t USING s ON t.id = s.id".to_string(),
                AcknowledgeReason::UnknownRisk,
            );

            assert!(matches!(
                ctx.status,
                SqlModalStatus::ConfirmingAnalyzeRisk { .. }
            ));
            assert_eq!(ctx.active_tab, SqlModalTab::Plan);
        }

        #[test]
        fn cancel_resets_risk_confirmation_to_normal() {
            let mut ctx = SqlModalContext::default();
            ctx.begin_confirming_risk(AcknowledgeReason::TargetNameUnavailable, "DROP".to_string());

            ctx.cancel_confirmation();

            assert_eq!(ctx.status, SqlModalStatus::Normal);
        }

        #[test]
        fn cancel_resets_analyze_risk_confirmation_to_normal() {
            let mut ctx = SqlModalContext::default();
            ctx.begin_confirming_analyze_risk(
                "GRANT SELECT ON users TO role1".to_string(),
                AcknowledgeReason::UnknownRisk,
            );

            ctx.cancel_confirmation();

            assert_eq!(ctx.status, SqlModalStatus::Normal);
        }
    }

    mod completion {
        use super::*;

        #[test]
        fn schedule_preserves_popup_visibility() {
            let mut ctx = SqlModalContext::default();
            let debounce_until = Instant::now();
            ctx.completion.visible = true;

            ctx.schedule_completion(debounce_until);

            assert!(ctx.completion.visible);
            assert_eq!(ctx.completion_debounce, Some(debounce_until));
        }

        #[test]
        fn schedule_after_dismiss_hides_popup() {
            let mut ctx = SqlModalContext::default();
            let debounce_until = Instant::now();
            ctx.completion.visible = true;

            ctx.schedule_completion_after_dismiss(debounce_until);

            assert!(!ctx.completion.visible);
            assert_eq!(ctx.completion_debounce, Some(debounce_until));
        }

        #[test]
        fn navigation_wraps_selection() {
            let mut ctx = SqlModalContext::default();
            ctx.apply_completion_update(&[candidate("a"), candidate("b")], 0, true);

            ctx.completion_prev();
            assert_eq!(ctx.completion.selected_index, 1);

            ctx.completion_next();
            assert_eq!(ctx.completion.selected_index, 0);
        }

        #[test]
        fn selected_replacement_returns_trigger_and_text() {
            let mut ctx = SqlModalContext::default();
            ctx.apply_completion_update(
                &[CompletionCandidate {
                    text: "users".to_string(),
                    kind: CompletionKind::Table,
                    score: 1,
                }],
                7,
                true,
            );

            assert_eq!(
                ctx.selected_completion_replacement(),
                Some((7, "users".to_string()))
            );
        }

        #[test]
        fn accepting_quoted_identifier_updates_cursor_after_replacement() {
            let mut ctx = SqlModalContext::default();
            ctx.editor.set_content("SELECT * FROM order".to_string());
            ctx.apply_completion_update(
                &[CompletionCandidate {
                    text: "`order``items`".to_string(),
                    kind: CompletionKind::Table,
                    score: 1,
                }],
                14,
                true,
            );

            ctx.accept_selected_completion(10);

            assert_eq!(ctx.editor.content(), "SELECT * FROM `order``items`");
            assert_eq!(ctx.editor.cursor(), 28);
        }
    }

    mod adhoc_status {
        use super::*;

        #[test]
        fn finish_statuses_store_payload_and_reset() {
            let mut ctx = SqlModalContext::default();

            let snapshot = AdhocSuccessSnapshot {
                command_tag: None,
                row_count: 1,
                execution_time_ms: 10,
                mysql_diagnostics: Vec::new(),
            };
            ctx.finish_adhoc_success(snapshot.clone());
            assert!(matches!(
                ctx.status(),
                SqlModalStatus::Success(payload) if payload == &snapshot
            ));

            ctx.finish_adhoc_error("syntax error".to_string());

            assert!(matches!(
                ctx.status(),
                SqlModalStatus::Error(error) if error == "syntax error"
            ));

            ctx.enter_normal();

            assert_eq!(ctx.status(), &SqlModalStatus::Normal);
        }
    }

    mod visible_rows {
        use super::*;

        #[test]
        fn uses_fallback_when_terminal_height_is_zero() {
            assert_eq!(sql_modal_visible_rows(0), SQL_MODAL_VISIBLE_ROWS_FALLBACK);
        }

        #[test]
        fn clamps_to_one_for_small_terminal() {
            assert_eq!(sql_modal_visible_rows(1), 1);
            assert_eq!(sql_modal_visible_rows(8), 1);
        }
    }
}
