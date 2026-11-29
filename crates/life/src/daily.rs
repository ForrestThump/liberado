//! Daily note domain: read and append using `config.daily_note_pattern`.
//!
//! Pattern placeholders: `{YYYY}`, `{MM}`, `{DD}`, `{date}` (`YYYY-MM-DD`).

use jiff::civil::Date;
use liberado_common::WriteProvenance;
use serde::{Deserialize, Serialize};

use crate::error::{LifeError, LifeResult};
use crate::store::{CasDecision, LifeService, normalize_rel_path, parse_ymd};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyNoteView {
    pub date: String,
    pub path: String,
    pub exists: bool,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct AppendDailyNoteRequest {
    pub text: String,
    /// Optional `YYYY-MM-DD`; defaults to operator local today.
    pub date: Option<String>,
    /// Optional `## <heading>` section to append under.
    pub heading: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AppendDailyNoteResponse {
    pub date: String,
    pub path: String,
    pub appended: bool,
}

impl LifeService {
    pub fn daily_note_path(&self, date: Date) -> LifeResult<String> {
        let rendered = self
            .config()
            .daily_note_pattern
            .replace("{YYYY}", &format!("{:04}", date.year()))
            .replace("{MM}", &format!("{:02}", date.month()))
            .replace("{DD}", &format!("{:02}", date.day()))
            .replace("{date}", &date.to_string());
        normalize_rel_path(&rendered)
    }

    pub async fn read_daily_note(&self, date_raw: Option<&str>) -> LifeResult<DailyNoteView> {
        let date = match date_raw {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let path = self.daily_note_path(date)?;
        match self.vault().read_optional(&path).await? {
            Some(content) => Ok(DailyNoteView {
                date: date.to_string(),
                path,
                exists: true,
                content,
            }),
            None => Ok(DailyNoteView {
                date: date.to_string(),
                path,
                exists: false,
                content: String::new(),
            }),
        }
    }

    pub async fn append_daily_note(
        &self,
        req: &AppendDailyNoteRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<AppendDailyNoteResponse> {
        let text = req.text.trim();
        if text.is_empty() {
            return Err(LifeError::BadRequest(
                "daily note append text must not be empty".into(),
            ));
        }
        let date = match req.date.as_deref() {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let heading = req
            .heading
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(|h| h.trim_start_matches('#').trim().to_string());
        if heading
            .as_deref()
            .is_some_and(|h| h.contains('\n') || h.contains('\r'))
        {
            return Err(LifeError::BadRequest(
                "heading must be a single line".into(),
            ));
        }
        let marker = req
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(idempotency_marker)
            .transpose()?;

        let path = self.daily_note_path(date)?;
        let entry = match &marker {
            Some(m) => format!("{text} {m}"),
            None => text.to_string(),
        };
        let date_str = date.to_string();
        let path_out = path.clone();

        self.update_note_cas(&path, provenance, |current| {
            if let (Some(existing), Some(m)) = (current, marker.as_deref())
                && existing.contains(m)
            {
                return Ok(CasDecision::NoChange(AppendDailyNoteResponse {
                    date: date_str.clone(),
                    path: path_out.clone(),
                    appended: false,
                }));
            }
            let base = current
                .map(str::to_string)
                .unwrap_or_else(|| format!("# {date_str}\n"));
            let updated = match heading.as_deref() {
                Some(h) => append_under_heading(&base, h, &entry),
                None => append_at_end(&base, &entry),
            };
            Ok(CasDecision::Write {
                content: updated,
                value: AppendDailyNoteResponse {
                    date: date_str.clone(),
                    path: path_out.clone(),
                    appended: true,
                },
            })
        })
        .await
    }
}

fn idempotency_marker(key: &str) -> LifeResult<String> {
    if key.contains("-->") || key.contains('\n') || key.contains('\r') {
        return Err(LifeError::BadRequest(
            "idempotency_key contains invalid characters".into(),
        ));
    }
    Ok(format!("<!-- lib:id={key} -->"))
}

fn append_at_end(base: &str, entry: &str) -> String {
    if base.is_empty() {
        return format!("{entry}\n");
    }
    if base.ends_with('\n') {
        format!("{base}\n{entry}\n")
    } else {
        format!("{base}\n\n{entry}\n")
    }
}

fn append_under_heading(base: &str, heading: &str, entry: &str) -> String {
    let target = format!("## {heading}");
    let lines: Vec<&str> = base.lines().collect();
    let Some(start_idx) = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case(&target))
    else {
        let mut out = base.trim_end().to_string();
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("{target}\n{entry}\n"));
        return out;
    };

    let mut insert_at = lines.len();
    for (idx, line) in lines.iter().enumerate().skip(start_idx + 1) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") || trimmed.starts_with("# ") {
            insert_at = idx;
            break;
        }
    }
    let mut rebuilt: Vec<String> = lines.into_iter().map(str::to_string).collect();
    // Insert right before trailing blank lines preceding the next heading.
    let mut pos = insert_at;
    while pos > start_idx + 1 && rebuilt[pos - 1].trim().is_empty() {
        pos -= 1;
    }
    rebuilt.insert(pos, entry.to_string());
    let mut joined = rebuilt.join("\n");
    joined.push('\n');
    joined
}
