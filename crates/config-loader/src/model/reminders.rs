//! `[reminders]` in `tuning.toml` — durable reminder outbox defaults.

use liberado_common::{UserTimezone, UtcStamp};
use serde::{Deserialize, Serialize};

/// Catch-up policy for mechanical reminder schedules. Model schedules stay `skip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatchUpPolicy {
    #[default]
    OnceWithin,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemindersConfig {
    pub catch_up: CatchUpPolicy,
    /// Human duration, e.g. `6h`.
    pub once_within: String,
    pub max_catchup_per_boot: u32,
    pub max_attempts: u32,
    /// Optional start of quiet hours in 24-hour `HH:MM` (evaluated in `topology.timezone`),
    /// e.g. `"22:00"`. Non-urgent outbox delivery pauses until `quiet_end`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_start: Option<String>,
    /// Optional end of quiet hours in 24-hour `HH:MM` (evaluated in `topology.timezone`),
    /// e.g. `"07:00"`. Must be paired with `quiet_start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_end: Option<String>,
    pub channels: ReminderChannelsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReminderChannelsConfig {
    pub telegram: TelegramReminderConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramReminderConfig {
    /// `fallback` | `always` | `off`
    #[serde(default = "default_telegram_mode")]
    pub mode: String,
}

fn default_telegram_mode() -> String {
    "fallback".into()
}

impl Default for RemindersConfig {
    fn default() -> Self {
        Self {
            catch_up: CatchUpPolicy::OnceWithin,
            once_within: "6h".into(),
            max_catchup_per_boot: 20,
            max_attempts: 8,
            quiet_start: None,
            quiet_end: None,
            channels: ReminderChannelsConfig::default(),
        }
    }
}

impl Default for TelegramReminderConfig {
    fn default() -> Self {
        Self {
            mode: default_telegram_mode(),
        }
    }
}

impl RemindersConfig {
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !matches!(
            self.channels.telegram.mode.as_str(),
            "fallback" | "always" | "off"
        ) {
            out.push(format!(
                "reminders.channels.telegram.mode must be fallback, always, or off (got '{}')",
                self.channels.telegram.mode
            ));
        }
        if self.max_catchup_per_boot == 0 {
            out.push("reminders.max_catchup_per_boot must be at least 1".into());
        }
        if self.max_attempts == 0 {
            out.push("reminders.max_attempts must be at least 1".into());
        }
        if parse_duration(&self.once_within).is_none() {
            out.push(format!(
                "reminders.once_within is not a valid duration ('{}')",
                self.once_within
            ));
        }
        self.validate_quiet_hours(&mut out);
        out
    }

    fn validate_quiet_hours(&self, out: &mut Vec<String>) {
        match (&self.quiet_start, &self.quiet_end) {
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => {
                out.push("reminders.quiet_start and reminders.quiet_end must both be set".into());
            }
            (Some(start), Some(end)) => {
                let s = parse_hhmm(start);
                let e = parse_hhmm(end);
                if s.is_none() {
                    out.push(format!(
                        "reminders.quiet_start must be HH:MM 24h (got '{start}')"
                    ));
                }
                if e.is_none() {
                    out.push(format!(
                        "reminders.quiet_end must be HH:MM 24h (got '{end}')"
                    ));
                }
                if let (Some(sv), Some(ev)) = (s, e)
                    && sv == ev
                {
                    out.push("reminders.quiet_start and reminders.quiet_end must differ".into());
                }
            }
        }
    }

    /// True when `now` falls inside the configured `[quiet_start, quiet_end)` window in `tz_name`.
    /// Supports both overnight windows (`22:00` → `07:00`) and same-day windows (`13:00` → `14:00`).
    pub fn in_quiet_hours(&self, now: UtcStamp, tz_name: &str) -> bool {
        let (Some(start_raw), Some(end_raw)) = (&self.quiet_start, &self.quiet_end) else {
            return false;
        };
        let (Some(start), Some(end)) = (parse_hhmm(start_raw), parse_hhmm(end_raw)) else {
            return false;
        };
        let tz = UserTimezone::parse(tz_name).unwrap_or_else(|_| UserTimezone::default_zone());
        let local = tz.at(now);
        let minute_of_day = u16::from(local.hour() as u8) * 60 + u16::from(local.minute() as u8);
        if start < end {
            minute_of_day >= start && minute_of_day < end
        } else {
            minute_of_day >= start || minute_of_day < end
        }
    }

    pub fn once_within_secs(&self) -> Option<u64> {
        parse_duration(&self.once_within)
    }
}

pub fn parse_duration(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hours) = trimmed.strip_suffix('h') {
        let n: u64 = hours.parse().ok()?;
        return Some(n.saturating_mul(3600));
    }
    if let Some(minutes) = trimmed.strip_suffix('m') {
        let n: u64 = minutes.parse().ok()?;
        return Some(n.saturating_mul(60));
    }
    if let Some(seconds) = trimmed.strip_suffix('s') {
        return seconds.parse().ok();
    }
    None
}

/// Parse a 24-hour `HH:MM` clock string into minutes since midnight (`0..1440`).
pub fn parse_hhmm(text: &str) -> Option<u16> {
    let (h, m) = text.trim().split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let hour: u16 = h.parse().ok()?;
    let minute: u16 = m.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_table_matches_plan_defaults() {
        let cfg = RemindersConfig::default();
        assert_eq!(cfg.catch_up, CatchUpPolicy::OnceWithin);
        assert_eq!(cfg.once_within, "6h");
        assert_eq!(cfg.max_catchup_per_boot, 20);
        assert_eq!(cfg.max_attempts, 8);
        assert_eq!(cfg.channels.telegram.mode, "fallback");
        assert!(cfg.problems().is_empty());
    }

    #[test]
    fn invalid_telegram_mode_is_reported() {
        let mut cfg = RemindersConfig::default();
        cfg.channels.telegram.mode = "dual".into();
        assert!(
            cfg.problems()
                .iter()
                .any(|line| line.contains("telegram.mode"))
        );
    }

    #[test]
    fn quiet_hours_handles_overnight_daytime_and_validation() {
        let mut cfg = RemindersConfig {
            quiet_start: Some("22:00".into()),
            ..RemindersConfig::default()
        };
        assert!(
            cfg.problems()
                .iter()
                .any(|p| p.contains("must both be set"))
        );

        cfg.quiet_end = Some("07:00".into());
        assert!(cfg.problems().is_empty());
        // 23:30 UTC is inside [22:00, 07:00)
        assert!(cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 26, 23, 30, 0).unwrap(),
            "UTC"
        ));
        // 06:59 UTC is inside [22:00, 07:00)
        assert!(cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 27, 6, 59, 0).unwrap(),
            "UTC"
        ));
        // 07:00 UTC is outside (end exclusive)
        assert!(!cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 27, 7, 0, 0).unwrap(),
            "UTC"
        ));
        // 14:00 UTC is outside
        assert!(!cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 27, 14, 0, 0).unwrap(),
            "UTC"
        ));

        // Same-day quiet window
        cfg.quiet_start = Some("13:00".into());
        cfg.quiet_end = Some("14:30".into());
        assert!(cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 27, 13, 15, 0).unwrap(),
            "UTC"
        ));
        assert!(!cfg.in_quiet_hours(
            UtcStamp::from_civil_utc(2026, 12, 27, 15, 0, 0).unwrap(),
            "UTC"
        ));
    }
}
