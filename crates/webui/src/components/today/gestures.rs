//! Pure touch-swipe and long-press gesture helpers for Today task and reminder rows.

/// Minimum horizontal travel (px) before locking a touch into a horizontal swipe instead of scroll.
pub const SWIPE_LOCK_PX: f64 = 12.0;
/// Horizontal travel (px) required on release to commit a swipe action.
pub const SWIPE_TRIGGER_PX: f64 = 80.0;
/// Maximum visual slide distance (px) while dragging.
pub const SWIPE_MAX_PX: f64 = 120.0;
/// Hold duration (ms) that opens the row's action sheet when the finger stays still.
pub const LONG_PRESS_MS: f64 = 480.0;
/// Movement tolerance (px) before a hold is considered a scroll/drag rather than a long press.
pub const HOLD_SLOP_PX: f64 = 10.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchDragState {
    pub start_x: f64,
    pub start_y: f64,
    pub start_ms: f64,
    pub offset_x: f64,
    pub locked_horizontal: bool,
    pub moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeOutcome {
    None,
    Right,
    Left,
    LongPress,
}

pub fn begin_touch(x: f64, y: f64, now_ms: f64) -> TouchDragState {
    TouchDragState {
        start_x: x,
        start_y: y,
        start_ms: now_ms,
        offset_x: 0.0,
        locked_horizontal: false,
        moved: false,
    }
}

/// Update drag state from a touchmove coordinate. Returns `true` when the gesture is locked into
/// a horizontal swipe (the row should visually follow the finger).
pub fn update_touch(state: &mut TouchDragState, x: f64, y: f64) -> bool {
    let dx = x - state.start_x;
    let dy = y - state.start_y;
    if dx.abs() > HOLD_SLOP_PX || dy.abs() > HOLD_SLOP_PX {
        state.moved = true;
    }
    if !state.locked_horizontal {
        if dx.abs() >= SWIPE_LOCK_PX && dx.abs() > dy.abs() * 1.2 {
            state.locked_horizontal = true;
        } else {
            return false;
        }
    }
    state.offset_x = dx.clamp(-SWIPE_MAX_PX, SWIPE_MAX_PX);
    true
}

/// Classify a completed touch gesture on `touchend`.
pub fn finish_touch(state: TouchDragState, now_ms: f64) -> SwipeOutcome {
    if state.locked_horizontal {
        if state.offset_x >= SWIPE_TRIGGER_PX {
            return SwipeOutcome::Right;
        }
        if state.offset_x <= -SWIPE_TRIGGER_PX {
            return SwipeOutcome::Left;
        }
        return SwipeOutcome::None;
    }
    if !state.moved && (now_ms - state.start_ms) >= LONG_PRESS_MS {
        return SwipeOutcome::LongPress;
    }
    SwipeOutcome::None
}

/// Build a clear, tool-ready prompt when delegating a `/today` task to an agent chat session.
pub fn agent_prompt_for_task(task_text: &str) -> String {
    format!(
        "Please work on or research this task for me. Use web search and scraping tools when \
helpful to verify exact specs, part numbers, or prices, then give me a concise verified answer \
and concrete next steps:\n\n{}",
        task_text.trim()
    )
}

pub fn browser_now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0.0
    }
}

/// CSS class for the sliding foreground layer of a Today row.
pub fn swipe_fg_class(dragging: bool) -> &'static str {
    if dragging {
        "today-swipe-fg dragging"
    } else {
        "today-swipe-fg"
    }
}

/// CSS class for the swipe-reveal background layer of a Today row.
pub fn swipe_bg_class(offset_x: f64) -> &'static str {
    if offset_x > 16.0 {
        "today-swipe-bg swipe-right"
    } else if offset_x < -16.0 {
        "today-swipe-bg swipe-left"
    } else {
        "today-swipe-bg"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipe_classes_reflect_drag_state_and_direction() {
        assert_eq!(swipe_fg_class(false), "today-swipe-fg");
        assert_eq!(swipe_fg_class(true), "today-swipe-fg dragging");
        assert_eq!(swipe_bg_class(0.0), "today-swipe-bg");
        assert_eq!(swipe_bg_class(24.0), "today-swipe-bg swipe-right");
        assert_eq!(swipe_bg_class(-24.0), "today-swipe-bg swipe-left");
    }

    #[test]
    fn swipe_right_and_left_commit_only_past_threshold() {
        let mut right = begin_touch(50.0, 100.0, 1_000.0);
        assert!(!update_touch(&mut right, 55.0, 101.0));
        assert!(update_touch(&mut right, 140.0, 104.0));
        assert_eq!(right.offset_x, 90.0);
        assert_eq!(finish_touch(right, 1_200.0), SwipeOutcome::Right);

        let mut short = begin_touch(50.0, 100.0, 1_000.0);
        assert!(update_touch(&mut short, 100.0, 102.0));
        assert_eq!(finish_touch(short, 1_150.0), SwipeOutcome::None);

        let mut left = begin_touch(200.0, 100.0, 1_000.0);
        assert!(update_touch(&mut left, 40.0, 105.0));
        assert_eq!(left.offset_x, -SWIPE_MAX_PX);
        assert_eq!(finish_touch(left, 1_200.0), SwipeOutcome::Left);
    }

    #[test]
    fn vertical_scroll_cancels_swipe_and_long_press() {
        let mut scroll = begin_touch(100.0, 100.0, 1_000.0);
        assert!(!update_touch(&mut scroll, 105.0, 150.0));
        assert!(scroll.moved);
        assert!(!scroll.locked_horizontal);
        assert_eq!(
            finish_touch(scroll, 1_000.0 + LONG_PRESS_MS + 200.0),
            SwipeOutcome::None
        );
    }

    #[test]
    fn stationary_hold_triggers_long_press_and_tap_does_not() {
        let tap = begin_touch(100.0, 100.0, 1_000.0);
        assert_eq!(
            finish_touch(tap, 1_000.0 + LONG_PRESS_MS - 1.0),
            SwipeOutcome::None
        );

        let mut hold = begin_touch(100.0, 100.0, 1_000.0);
        assert!(!update_touch(&mut hold, 103.0, 102.0));
        assert_eq!(
            finish_touch(hold, 1_000.0 + LONG_PRESS_MS),
            SwipeOutcome::LongPress
        );
    }

    #[test]
    fn agent_prompt_includes_trimmed_task_text() {
        let prompt = agent_prompt_for_task("  Verify 2009 Camry oil filter  ");
        assert!(prompt.contains("Verify 2009 Camry oil filter"));
        assert!(prompt.contains("web search"));
    }
}
