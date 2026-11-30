//! Events domain: Obsidian Full Calendar frontmatter notes in `config.calendar_dir`.
//!
//! Uses the exact Full Calendar frontmatter keys (`title`, `allDay`, `date`, `endDate`,
//! `startTime`, `endTime`, `daysOfWeek`, `startRecur`, `endRecur`, `completed`) read by
//! `liberado-daemon::vault_pings::events`.

use std::collections::BTreeMap;

use jiff::Span;
use jiff::civil::{Date, Weekday};
use liberado_common::WriteProvenance;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{LifeError, LifeResult};
use crate::store::{CasDecision, LifeService, normalize_rel_path, parse_ymd, walk_markdown_notes};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LifeEvent {
    pub title: String,
    pub date: String,
    pub end_date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    pub all_day: bool,
    pub recurring: bool,
    pub note_path: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListEventsQuery {
    /// Start date `YYYY-MM-DD`; defaults to operator local today.
    pub from_date: Option<String>,
    /// Inclusive horizon in days (default 7, max 90).
    pub days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CreateEventRequest {
    pub title: String,
    pub date: String,
    pub end_date: Option<String>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub all_day: Option<bool>,
    pub notes: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateEventResponse {
    pub created: bool,
    pub event: LifeEvent,
}

impl LifeService {
    pub async fn list_events(&self, query: &ListEventsQuery) -> LifeResult<Vec<LifeEvent>> {
        let from = match query.from_date.as_deref() {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let days = query.days.unwrap_or(7).clamp(0, 90);
        let to = from
            .checked_add(Span::new().days(days))
            .map_err(|e| LifeError::BadRequest(e.to_string()))?;

        let calendar_dir = normalize_rel_path(&self.config().calendar_dir)?;
        let mut events = Vec::new();
        for (rel, content) in walk_markdown_notes(self.vault().root(), Some(&calendar_dir)) {
            events.extend(parse_events_in_note(&rel, &content, from, to));
        }
        events.sort_by(|a, b| {
            a.date
                .cmp(&b.date)
                .then_with(|| a.start_time.cmp(&b.start_time))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.note_path.cmp(&b.note_path))
        });
        Ok(events)
    }

    pub async fn create_event(
        &self,
        req: &CreateEventRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CreateEventResponse> {
        let title = validate_title(&req.title)?;
        let date = parse_ymd(&req.date)?;
        let end_date = match req.end_date.as_deref() {
            Some(raw) => parse_ymd(raw)?,
            None => date,
        };
        if end_date < date {
            return Err(LifeError::BadRequest(
                "end_date must not be earlier than date".into(),
            ));
        }
        let start_time = req.start_time.as_deref().map(validate_hhmm).transpose()?;
        let end_time = req.end_time.as_deref().map(validate_hhmm).transpose()?;
        let all_day = req
            .all_day
            .unwrap_or(start_time.is_none() && end_time.is_none());

        let calendar_dir = normalize_rel_path(&self.config().calendar_dir)?;
        let slug = slugify(&title);
        let key_token = req
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(short_key_hash);
        let filename = match &key_token {
            Some(h) => format!("{date}-{slug}-{h}.md"),
            None => format!("{date}-{slug}.md"),
        };
        let rel_path = format!("{}/{}", calendar_dir.trim_end_matches('/'), filename);
        let rendered = render_event_note(
            &title,
            date,
            end_date,
            start_time.as_deref(),
            end_time.as_deref(),
            all_day,
            key_token.as_deref(),
            req.notes.as_deref(),
        );
        let event_view = LifeEvent {
            title,
            date: date.to_string(),
            end_date: end_date.to_string(),
            start_time,
            end_time,
            all_day,
            recurring: false,
            note_path: rel_path.clone(),
        };

        self.update_note_cas(&rel_path, provenance, |current| {
            if let Some(existing) = current {
                if key_token.is_some() {
                    let stored =
                        parse_single_event_note(&rel_path, existing).unwrap_or_else(|| {
                            event_view.clone()
                        });
                    return Ok(CasDecision::NoChange(CreateEventResponse {
                        created: false,
                        event: stored,
                    }));
                }
                if existing == rendered {
                    return Ok(CasDecision::NoChange(CreateEventResponse {
                        created: false,
                        event: event_view.clone(),
                    }));
                }
                return Err(LifeError::Conflict(format!(
                    "event note '{rel_path}' already exists; pass an idempotency_key or distinct title"
                )));
            }
            Ok(CasDecision::Write {
                content: rendered.clone(),
                value: CreateEventResponse {
                    created: true,
                    event: event_view.clone(),
                },
            })
        })
        .await
    }
}

fn validate_title(raw: &str) -> LifeResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LifeError::BadRequest(
            "event title must not be empty".into(),
        ));
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(LifeError::BadRequest(
            "event title must be a single line".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_hhmm(raw: &str) -> LifeResult<String> {
    let t = raw.trim();
    let Some((h, m)) = t.split_once(':') else {
        return Err(LifeError::BadRequest(format!("invalid HH:MM time '{raw}'")));
    };
    let hour: u8 = h
        .parse()
        .map_err(|_| LifeError::BadRequest(format!("invalid hour in '{raw}'")))?;
    let min: u8 = m
        .parse()
        .map_err(|_| LifeError::BadRequest(format!("invalid minute in '{raw}'")))?;
    if hour > 23 || min > 59 {
        return Err(LifeError::BadRequest(format!("time out of range: '{raw}'")));
    }
    Ok(format!("{hour:02}:{min:02}"))
}

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "event".to_string()
    } else {
        trimmed.to_string()
    }
}

fn short_key_hash(key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"liberado-event-v1:");
    hasher.update(key.as_bytes());
    let d = hasher.finalize();
    format!("{:02x}{:02x}{:02x}", d[0], d[1], d[2])
}

#[allow(clippy::too_many_arguments)]
fn render_event_note(
    title: &str,
    date: Date,
    end_date: Date,
    start_time: Option<&str>,
    end_time: Option<&str>,
    all_day: bool,
    liberado_id: Option<&str>,
    notes: Option<&str>,
) -> String {
    let escaped_title = title.replace('"', "\\\"");
    let mut out = String::from("---\n");
    out.push_str(&format!("title: \"{escaped_title}\"\n"));
    out.push_str(&format!("allDay: {all_day}\n"));
    out.push_str(&format!("date: {date}\n"));
    if end_date != date {
        out.push_str(&format!("endDate: {end_date}\n"));
    }
    if let Some(st) = start_time {
        out.push_str(&format!("startTime: \"{st}\"\n"));
    }
    if let Some(et) = end_time {
        out.push_str(&format!("endTime: \"{et}\"\n"));
    }
    out.push_str("type: single\n");
    if let Some(id) = liberado_id {
        out.push_str(&format!("liberado_id: \"{id}\"\n"));
    }
    out.push_str("---\n");
    if let Some(body) = notes.map(str::trim).filter(|s| !s.is_empty()) {
        out.push('\n');
        out.push_str(body);
        out.push('\n');
    }
    out
}

fn parse_events_in_note(rel: &str, content: &str, from: Date, to: Date) -> Vec<LifeEvent> {
    let Some(yaml) = liberado_common::extract_frontmatter(content) else {
        return Vec::new();
    };
    let map = parse_simple_yaml(yaml);
    if map
        .get("completed")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return Vec::new();
    }
    let title = map
        .get("title")
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title_from_path(rel));
    let start_time = map.get("startTime").cloned().filter(|s| !s.is_empty());
    let end_time = map.get("endTime").cloned().filter(|s| !s.is_empty());
    let all_day = map
        .get("allDay")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(start_time.is_none() && end_time.is_none());

    if let Some(days_raw) = map.get("daysOfWeek") {
        return expand_recurring_events(
            rel, &title, &map, days_raw, start_time, end_time, all_day, from, to,
        );
    }
    let Some(date) = map.get("date").and_then(|v| v.parse::<Date>().ok()) else {
        return Vec::new();
    };
    let end_date = map
        .get("endDate")
        .and_then(|v| v.parse::<Date>().ok())
        .unwrap_or(date);
    if end_date < from || date > to {
        return Vec::new();
    }
    vec![LifeEvent {
        title,
        date: date.to_string(),
        end_date: end_date.to_string(),
        start_time,
        end_time,
        all_day,
        recurring: false,
        note_path: rel.to_string(),
    }]
}

fn parse_single_event_note(rel: &str, content: &str) -> Option<LifeEvent> {
    let yaml = liberado_common::extract_frontmatter(content)?;
    let map = parse_simple_yaml(yaml);
    let title = map
        .get("title")
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title_from_path(rel));
    let date = map.get("date")?.parse::<Date>().ok()?;
    let end_date = map
        .get("endDate")
        .and_then(|v| v.parse::<Date>().ok())
        .unwrap_or(date);
    let start_time = map.get("startTime").cloned().filter(|s| !s.is_empty());
    let end_time = map.get("endTime").cloned().filter(|s| !s.is_empty());
    let all_day = map
        .get("allDay")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(start_time.is_none() && end_time.is_none());
    Some(LifeEvent {
        title,
        date: date.to_string(),
        end_date: end_date.to_string(),
        start_time,
        end_time,
        all_day,
        recurring: false,
        note_path: rel.to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn expand_recurring_events(
    rel: &str,
    title: &str,
    map: &BTreeMap<String, String>,
    days_raw: &str,
    start_time: Option<String>,
    end_time: Option<String>,
    all_day: bool,
    from: Date,
    to: Date,
) -> Vec<LifeEvent> {
    let letters: Vec<char> = days_raw
        .chars()
        .filter(|c| {
            matches!(
                c.to_ascii_uppercase(),
                'M' | 'T' | 'W' | 'R' | 'F' | 'S' | 'U'
            )
        })
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if letters.is_empty() {
        return Vec::new();
    }
    let start_recur = map.get("startRecur").and_then(|v| v.parse::<Date>().ok());
    let end_recur = map.get("endRecur").and_then(|v| v.parse::<Date>().ok());
    let mut cursor = start_recur.map_or(from, |s| s.max(from));
    let last = end_recur.map_or(to, |e| e.min(to));
    let mut out = Vec::new();
    while cursor <= last {
        if letters.contains(&weekday_letter(cursor.weekday())) {
            out.push(LifeEvent {
                title: title.to_string(),
                date: cursor.to_string(),
                end_date: cursor.to_string(),
                start_time: start_time.clone(),
                end_time: end_time.clone(),
                all_day,
                recurring: true,
                note_path: rel.to_string(),
            });
        }
        let Ok(next) = cursor.checked_add(Span::new().days(1)) else {
            break;
        };
        cursor = next;
    }
    out
}

fn weekday_letter(day: Weekday) -> char {
    match day {
        Weekday::Monday => 'M',
        Weekday::Tuesday => 'T',
        Weekday::Wednesday => 'W',
        Weekday::Thursday => 'R',
        Weekday::Friday => 'F',
        Weekday::Saturday => 'S',
        Weekday::Sunday => 'U',
    }
}

fn parse_simple_yaml(yaml: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in yaml.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if !key.is_empty() {
            map.insert(key.to_string(), val.to_string());
        }
    }
    map
}

fn title_from_path(rel: &str) -> String {
    rel.rsplit('/')
        .next()
        .unwrap_or(rel)
        .trim_end_matches(".md")
        .to_string()
}

#[cfg(test)]
mod weekday_tests {
    use super::*;

    #[test]
    fn weekday_letter_maps_every_day_of_week() {
        assert_eq!(weekday_letter(Weekday::Monday), 'M');
        assert_eq!(weekday_letter(Weekday::Tuesday), 'T');
        assert_eq!(weekday_letter(Weekday::Wednesday), 'W');
        assert_eq!(weekday_letter(Weekday::Thursday), 'R');
        assert_eq!(weekday_letter(Weekday::Friday), 'F');
        assert_eq!(weekday_letter(Weekday::Saturday), 'S');
        assert_eq!(weekday_letter(Weekday::Sunday), 'U');
    }
}
