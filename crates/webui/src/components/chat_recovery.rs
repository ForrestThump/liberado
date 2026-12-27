//! Pure recovery decisions when a live chat SSE stream stalls, drops, or resumes.
//!
//! Kept free of `web_sys` so native unit tests exercise every branch while `chat_stream.rs` owns
//! the browser `EventSource`, watchdog interval, and DOM listener plumbing.

/// Maximum automatic SSE re-attach attempts before falling back to periodic conversation polling.
pub(super) const MAX_REATTACH_ATTEMPTS: u8 = 12;

/// Milliseconds without any SSE event (including 15s server heartbeats) before treating an open
/// `EventSource` as half-open / stalled and re-attaching.
pub(super) const STALL_TIMEOUT_MS: f64 = 25_000.0;

/// Milliseconds of quiet after which a `visibilitychange` or `online` event reconciles even if
/// `EventSource.readyState` has not transitioned to `CLOSED`.
pub(super) const RESUME_STALE_MS: f64 = 5_000.0;

/// Watchdog check interval while a live stream is open.
pub(super) const WATCHDOG_INTERVAL_MS: i32 = 5_000;

/// Polling cadence when a turn is still running on the daemon after SSE re-attach attempts fail.
pub(super) const POLL_FALLBACK_MS: u32 = 4_000;

/// Action to take after reconciling `/api/conversations/{id}` on an SSE disconnect or stall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DisconnectAction {
    /// The turn is still running and SSE retry budget remains: keep `sending` true, wait
    /// `delay_ms`, and re-open `/api/conversations/{id}/attach` with `next_attempt`.
    Reattach { next_attempt: u8, delay_ms: u32 },
    /// The turn is still running after exhausting immediate SSE retries: keep `sending` true and
    /// poll `/api/conversations/{id}` again after `delay_ms` so the finished reply still lands
    /// without a manual page reload.
    PollAfter { delay_ms: u32 },
    /// The turn finished: keep the loaded durable messages and clear `sending`.
    Settle,
}

/// Action to take when fetching `/api/conversations/{id}` fails during disconnect recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FetchErrorAction {
    /// Still viewing this conversation and retry budget remains: back off and try again.
    Retry { next_attempt: u8, delay_ms: u32 },
    /// Still viewing this conversation and retry budget is exhausted: stop spinning.
    ClearSending,
    /// Reader already switched away: leave the new conversation's `sending` state untouched.
    Ignore,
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

/// Bounded backoff before re-attaching or retrying a failed history fetch.
///
/// Attempt `0` reconnects immediately; subsequent attempts back off `1s -> 2s -> 4s -> 5s` so a
/// brief mobile network blip does not burn every attempt in a few milliseconds.
pub(super) fn backoff_ms_for_attempt(attempt: u8) -> u32 {
    match attempt {
        0 => 0,
        1 => 1_000,
        2 => 2_000,
        3 => 4_000,
        _ => 5_000,
    }
}

/// Whether a live stream has been silent for at least `threshold_ms`.
pub(super) fn is_stream_stalled(last_activity_ms: f64, now_ms: f64, threshold_ms: f64) -> bool {
    (now_ms - last_activity_ms) >= threshold_ms
}

/// Decide whether to re-attach, keep polling, or settle onto durable history.
pub(super) fn decide_after_disconnect(turn_running: bool, attempt: u8) -> DisconnectAction {
    if !turn_running {
        return DisconnectAction::Settle;
    }
    if attempt < MAX_REATTACH_ATTEMPTS {
        DisconnectAction::Reattach {
            next_attempt: attempt + 1,
            delay_ms: backoff_ms_for_attempt(attempt),
        }
    } else {
        DisconnectAction::PollAfter {
            delay_ms: POLL_FALLBACK_MS,
        }
    }
}

/// Decide how to handle a failed `/api/conversations/{id}` fetch during disconnect recovery.
pub(super) fn decide_after_fetch_error(still_open: bool, attempt: u8) -> FetchErrorAction {
    if !still_open {
        return FetchErrorAction::Ignore;
    }
    if attempt < MAX_REATTACH_ATTEMPTS {
        FetchErrorAction::Retry {
            next_attempt: attempt + 1,
            delay_ms: backoff_ms_for_attempt(attempt.saturating_add(1)),
        }
    } else {
        FetchErrorAction::ClearSending
    }
}

/// Whether a tab-visible or network-online event should reconcile the open conversation from the
/// daemon. Reconciles when visible, a conversation is open, and either no live stream exists or
/// the current stream has been quiet long enough that it may be half-open after mobile sleep.
pub(super) fn should_refresh_on_resume(
    document_hidden: bool,
    active_conv_id: Option<&str>,
    has_live_stream: bool,
    last_activity_ms: f64,
    now_ms: f64,
) -> bool {
    if document_hidden || !active_conv_id.is_some_and(|id| !id.trim().is_empty()) {
        return false;
    }
    !has_live_stream || is_stream_stalled(last_activity_ms, now_ms, RESUME_STALE_MS)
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
    fn backoff_starts_immediate_and_caps_at_five_seconds() {
        assert_eq!(backoff_ms_for_attempt(0), 0);
        assert_eq!(backoff_ms_for_attempt(1), 1_000);
        assert_eq!(backoff_ms_for_attempt(2), 2_000);
        assert_eq!(backoff_ms_for_attempt(3), 4_000);
        assert_eq!(backoff_ms_for_attempt(4), 5_000);
        assert_eq!(backoff_ms_for_attempt(20), 5_000);
    }

    #[test]
    fn disconnect_reattaches_with_backoff_then_falls_back_to_polling_while_running() {
        assert_eq!(
            decide_after_disconnect(true, 0),
            DisconnectAction::Reattach {
                next_attempt: 1,
                delay_ms: 0,
            }
        );
        assert_eq!(
            decide_after_disconnect(true, 2),
            DisconnectAction::Reattach {
                next_attempt: 3,
                delay_ms: 2_000,
            }
        );
        assert_eq!(
            decide_after_disconnect(true, MAX_REATTACH_ATTEMPTS),
            DisconnectAction::PollAfter {
                delay_ms: POLL_FALLBACK_MS,
            }
        );
        assert_eq!(decide_after_disconnect(false, 0), DisconnectAction::Settle);
    }

    #[test]
    fn fetch_error_retries_with_backoff_for_open_chat_and_ignores_switched_chat() {
        assert_eq!(
            decide_after_fetch_error(true, 0),
            FetchErrorAction::Retry {
                next_attempt: 1,
                delay_ms: 1_000,
            }
        );
        assert_eq!(
            decide_after_fetch_error(true, MAX_REATTACH_ATTEMPTS),
            FetchErrorAction::ClearSending
        );
        assert_eq!(decide_after_fetch_error(false, 0), FetchErrorAction::Ignore);
    }

    #[test]
    fn stall_and_resume_detect_quiet_half_open_streams() {
        assert!(WATCHDOG_INTERVAL_MS > 0 && (WATCHDOG_INTERVAL_MS as f64) < STALL_TIMEOUT_MS);
        assert!(!is_stream_stalled(10_000.0, 20_000.0, STALL_TIMEOUT_MS));
        assert!(is_stream_stalled(
            10_000.0,
            10_000.0 + STALL_TIMEOUT_MS,
            STALL_TIMEOUT_MS
        ));

        // Hidden tab or missing conv never refreshes.
        assert!(!should_refresh_on_resume(
            true,
            Some("01CONV"),
            false,
            0.0,
            100_000.0
        ));
        assert!(!should_refresh_on_resume(
            false, None, false, 0.0, 100_000.0
        ));
        assert!(!should_refresh_on_resume(
            false,
            Some("  "),
            false,
            0.0,
            100_000.0
        ));
        // Fresh live stream skips resume refresh.
        assert!(!should_refresh_on_resume(
            false,
            Some("01CONV"),
            true,
            10_000.0,
            12_000.0
        ));
        // Quiet "open" stream past RESUME_STALE_MS refreshes even if readyState != CLOSED.
        assert!(should_refresh_on_resume(
            false,
            Some("01CONV"),
            true,
            10_000.0,
            10_000.0 + RESUME_STALE_MS
        ));
        // Closed stream always refreshes when visible.
        assert!(should_refresh_on_resume(
            false,
            Some("01CONV"),
            false,
            10_000.0,
            10_100.0
        ));
    }
}
