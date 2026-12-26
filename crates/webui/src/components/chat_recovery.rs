//! Pure recovery decisions when a live chat SSE stream drops or a backgrounded tab resumes.
//!
//! Kept free of `web_sys` so native unit tests exercise every branch while `chat_stream.rs` owns
//! the browser `EventSource` and DOM listener plumbing.

/// Maximum automatic re-attach attempts after unexpected SSE disconnects during one turn.
pub(super) const MAX_REATTACH_ATTEMPTS: u8 = 3;

/// Action to take after reconciling `/api/conversations/{id}` on an SSE disconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DisconnectAction {
    /// The turn is still running on the daemon and retry budget remains: keep `sending` true and
    /// re-open `/api/conversations/{id}/attach` with `next_attempt`.
    Reattach { next_attempt: u8 },
    /// The turn finished (or retry budget is spent): keep the loaded durable messages and clear
    /// `sending`.
    Settle,
}

/// Choose which conversation id to reconcile after a disconnect: an explicit attach target first,
/// otherwise the conversation id already announced on the live `session` signal.
pub(super) fn reconcile_conversation_id(
    explicit: Option<&str>,
    live_session: Option<&str>,
) -> Option<String> {
    explicit
        .or(live_session)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Decide whether to re-attach to a still-running turn or settle onto durable history.
pub(super) fn decide_after_disconnect(turn_running: bool, attempt: u8) -> DisconnectAction {
    if turn_running && attempt < MAX_REATTACH_ATTEMPTS {
        DisconnectAction::Reattach {
            next_attempt: attempt + 1,
        }
    } else {
        DisconnectAction::Settle
    }
}

/// Whether a failed history fetch during disconnect recovery may clear `sending`.
///
/// Only when the conversation that failed to fetch is still the one on screen — clearing `sending`
/// after the reader switched to another conversation could hide a live turn in that new chat.
pub(super) fn should_clear_sending_on_fetch_error(still_open: bool) -> bool {
    still_open
}

/// Whether a tab-visible or network-online event should reconcile the open conversation from the
/// daemon. Skips when the tab is hidden, no conversation is open, or a healthy SSE stream is
/// already open.
pub(super) fn should_refresh_on_resume(
    document_hidden: bool,
    active_conv_id: Option<&str>,
    has_live_stream: bool,
) -> bool {
    !document_hidden && !has_live_stream && active_conv_id.is_some_and(|id| !id.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_id_prefers_explicit_then_live_session_and_drops_blanks() {
        assert_eq!(
            reconcile_conversation_id(Some("01ATTACH"), Some("01LIVE")),
            Some("01ATTACH".to_string())
        );
        assert_eq!(
            reconcile_conversation_id(None, Some("  01LIVE  ")),
            Some("01LIVE".to_string())
        );
        assert_eq!(reconcile_conversation_id(None, Some("   ")), None);
        assert_eq!(reconcile_conversation_id(None, None), None);
    }

    #[test]
    fn disconnect_reattaches_while_running_until_attempt_cap() {
        assert_eq!(
            decide_after_disconnect(true, 0),
            DisconnectAction::Reattach { next_attempt: 1 }
        );
        assert_eq!(
            decide_after_disconnect(true, MAX_REATTACH_ATTEMPTS - 1),
            DisconnectAction::Reattach {
                next_attempt: MAX_REATTACH_ATTEMPTS
            }
        );
        assert_eq!(
            decide_after_disconnect(true, MAX_REATTACH_ATTEMPTS),
            DisconnectAction::Settle
        );
        assert_eq!(decide_after_disconnect(false, 0), DisconnectAction::Settle);
    }

    #[test]
    fn fetch_error_clears_sending_only_for_the_still_open_conversation() {
        assert!(should_clear_sending_on_fetch_error(true));
        assert!(!should_clear_sending_on_fetch_error(false));
    }

    #[test]
    fn resume_refreshes_only_when_visible_open_and_without_live_stream() {
        assert!(should_refresh_on_resume(false, Some("01CONV"), false));
        assert!(!should_refresh_on_resume(true, Some("01CONV"), false));
        assert!(!should_refresh_on_resume(false, Some("01CONV"), true));
        assert!(!should_refresh_on_resume(false, None, false));
        assert!(!should_refresh_on_resume(false, Some("  "), false));
    }
}
