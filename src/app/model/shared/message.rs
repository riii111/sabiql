use super::flash_timer::clear_expired;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct MessageState {
    revision: u64,
    pub(crate) last_error: Option<String>,
    pub(crate) last_success: Option<String>,
    pub(crate) expires_at: Option<Instant>,
}

impl MessageState {
    const SUCCESS_TIMEOUT_SECS: u64 = 3;

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn last_success(&self) -> Option<&str> {
        self.last_success.as_deref()
    }

    pub fn expires_at(&self) -> Option<Instant> {
        self.expires_at
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn keep_success_with_detail(&mut self, revision: u64, message: String) {
        if self.revision == revision {
            self.last_success = Some(message);
            self.expires_at = None;
        }
    }

    pub fn set_error(&mut self, msg: String) {
        self.revision += 1;
        self.last_error = Some(msg);
        self.last_success = None;
        self.expires_at = None;
    }

    pub fn set_success_at(&mut self, msg: String, now: Instant) {
        self.revision += 1;
        self.last_success = Some(msg);
        self.last_error = None;
        self.expires_at = Some(now + Duration::from_secs(Self::SUCCESS_TIMEOUT_SECS));
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub fn clear_expired_at(&mut self, now: Instant) {
        if clear_expired(&mut self.expires_at, now, |deadline| *deadline) {
            self.last_success = None;
        }
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.last_error = None;
        self.last_success = None;
        self.expires_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_instant() -> Instant {
        Instant::now()
    }

    #[test]
    fn set_error_clears_success_message() {
        let now = fixed_instant();
        let mut state = MessageState::default();
        state.set_success_at("Success!".to_string(), now);
        assert!(state.last_success().is_some());

        state.set_error("Error!".to_string());

        assert_eq!(state.last_error(), Some("Error!"));
        assert!(state.last_success().is_none());
        assert!(state.expires_at().is_none());
    }

    #[test]
    fn set_success_clears_error_message() {
        let now = fixed_instant();
        let mut state = MessageState::default();
        state.set_error("Error!".to_string());
        assert!(state.last_error().is_some());

        state.set_success_at("Success!".to_string(), now);

        assert_eq!(state.last_success(), Some("Success!"));
        assert!(state.last_error().is_none());
    }

    #[test]
    fn clear_expired_at_keeps_error_message() {
        let now = fixed_instant();
        let mut state = MessageState::default();
        state.set_error("Error".to_string());

        state.clear_expired_at(now + Duration::from_mins(1));

        assert_eq!(state.last_error(), Some("Error"));
        assert!(state.expires_at().is_none());
    }

    #[test]
    fn clear_expired_at_removes_expired_success() {
        let now = fixed_instant();
        let mut state = MessageState::default();
        state.set_success_at(
            "Success".to_string(),
            now.checked_sub(Duration::from_secs(MessageState::SUCCESS_TIMEOUT_SECS + 1))
                .unwrap(),
        );

        state.clear_expired_at(now);

        assert!(state.last_success().is_none());
        assert!(state.expires_at().is_none());
    }

    #[test]
    fn clear_error_removes_error_message() {
        let mut state = MessageState::default();
        state.set_error("Error".to_string());

        state.clear_error();

        assert!(state.last_error().is_none());
    }

    #[test]
    fn delayed_opener_failure_keeps_success_detail_after_expiry() {
        let mut state = MessageState::default();
        let now = fixed_instant();
        state.set_success_at("Saved".to_string(), now);
        let revision = state.revision();
        state.clear_expired_at(now + Duration::from_mins(1));

        state.keep_success_with_detail(revision, "Saved; opener failed".to_string());

        assert_eq!(state.last_success(), Some("Saved; opener failed"));
        assert!(state.expires_at().is_none());
    }

    #[test]
    fn cleared_notification_rejects_delayed_success_detail() {
        let mut state = MessageState::default();
        state.set_success_at("Saved".to_string(), fixed_instant());
        let revision = state.revision();
        state.clear();

        state.keep_success_with_detail(revision, "Saved; opener failed".to_string());

        assert!(state.last_success().is_none());
        assert!(state.last_error().is_none());
    }

    #[test]
    fn clear_removes_all_messages() {
        let mut state = MessageState::default();
        state.set_error("Error".to_string());

        state.clear();

        assert!(state.last_error().is_none());
        assert!(state.last_success().is_none());
        assert!(state.expires_at().is_none());
    }
}
