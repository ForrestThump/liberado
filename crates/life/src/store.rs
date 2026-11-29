//! Shared daemon-side life state: one vault handle, per-note locking, and bounded CAS retries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use liberado_common::{UtcStamp, WriteProvenance};
use liberado_config_loader::LifeConfig;
use liberado_outbox::Outbox;
use liberado_vault::{Vault, VaultError};

use crate::error::{LifeError, LifeResult};

const MAX_CAS_ATTEMPTS: usize = 4;

/// What a CAS note mutator decides after inspecting the current note text.
pub enum CasDecision<T> {
    /// Leave the file untouched (already in desired state / idempotent hit).
    NoChange(T),
    /// Persist `content` using optimistic CAS (`ExpectBlob` or `ExpectAbsent`) and return `value`.
    Write { content: String, value: T },
}

/// Daemon-owned life service shared across REST and MCP handlers.
pub struct LifeService {
    vault: Vault,
    outbox: Option<Arc<Outbox>>,
    config: LifeConfig,
    timezone: String,
    note_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl LifeService {
    pub fn new(
        vault: Vault,
        outbox: Option<Arc<Outbox>>,
        config: LifeConfig,
        timezone: impl Into<String>,
    ) -> Self {
        Self {
            vault,
            outbox,
            config,
            timezone: timezone.into(),
            note_locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    pub fn config(&self) -> &LifeConfig {
        &self.config
    }

    pub fn timezone(&self) -> &str {
        &self.timezone
    }

    pub(crate) fn require_outbox(&self) -> LifeResult<&Outbox> {
        self.outbox
            .as_deref()
            .ok_or_else(|| LifeError::Unavailable("outbox is not available".into()))
    }

    pub(crate) fn outbox(&self) -> Option<&Outbox> {
        self.outbox.as_deref()
    }

    /// Operator's current local calendar date in the configured IANA timezone.
    pub fn today_local(&self) -> Date {
        local_date_in_zone(UtcStamp::now(), &self.timezone)
    }

    /// Acquire the per-note lock, read the current content, compute an update, and commit with
    /// optimistic compare-and-swap. Retries up to [`MAX_CAS_ATTEMPTS`] on [`VaultError::Conflict`]
    /// so an external Obsidian save mid-call never causes silent data loss.
    pub async fn update_note_cas<T, F>(
        &self,
        rel_path: &str,
        provenance: &WriteProvenance,
        mut mutator: F,
    ) -> LifeResult<T>
    where
        F: FnMut(Option<&str>) -> LifeResult<CasDecision<T>>,
    {
        let normalized = normalize_rel_path(rel_path)?;
        let note_lock = self.note_lock(&normalized);
        let _guard = note_lock.lock().await;

        for attempt in 1..=MAX_CAS_ATTEMPTS {
            let current = self.vault.read_optional(&normalized).await?;
            match mutator(current.as_deref())? {
                CasDecision::NoChange(value) => return Ok(value),
                CasDecision::Write { content, value } => {
                    let write_res = match current.as_deref() {
                        Some(existing) => {
                            let hash = Vault::content_hash(existing);
                            self.vault
                                .write(&normalized, &content, Some(&hash), provenance)
                                .await
                        }
                        None => {
                            self.vault
                                .write_if_absent(&normalized, &content, provenance)
                                .await
                        }
                    };
                    match write_res {
                        Ok(()) => return Ok(value),
                        Err(VaultError::Conflict(reason)) if attempt < MAX_CAS_ATTEMPTS => {
                            tracing::debug!(
                                path = %normalized,
                                attempt,
                                %reason,
                                "CAS conflict on life note; re-reading and retrying"
                            );
                        }
                        Err(err) => return Err(err.into()),
                    }
                }
            }
        }
        Err(LifeError::Conflict(format!(
            "note '{normalized}' changed concurrently during write"
        )))
    }

    fn note_lock(&self, normalized_path: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .note_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.entry(normalized_path.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

pub(crate) fn normalize_rel_path(raw: &str) -> LifeResult<String> {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.trim_start_matches("./");
    if stripped.is_empty() {
        return Err(LifeError::BadRequest("note path must not be empty".into()));
    }
    if stripped.starts_with('/') || stripped.contains("..") {
        return Err(LifeError::BadRequest(format!(
            "invalid vault-relative path: '{raw}'"
        )));
    }
    Ok(stripped.to_string())
}

pub(crate) fn local_date_in_zone(now: UtcStamp, zone_name: &str) -> Date {
    let raw = liberado_outbox::local_date_of(now, zone_name);
    raw.parse::<Date>()
        .unwrap_or_else(|_| now.timestamp().to_zoned(TimeZone::UTC).date())
}

pub(crate) fn parse_ymd(raw: &str) -> LifeResult<Date> {
    raw.trim()
        .parse::<Date>()
        .map_err(|_| LifeError::BadRequest(format!("invalid YYYY-MM-DD date: '{raw}'")))
}

/// Walk readable Markdown notes inside `root`, skipping hidden directories (`.obsidian`, `.git`,
/// `.turbovault`) and `Archive` / `Temp` folders.
pub(crate) fn walk_markdown_notes(root: &Path, sub_dir: Option<&str>) -> Vec<(String, String)> {
    let start = match sub_dir {
        Some(rel) => root.join(rel),
        None => root.to_path_buf(),
    };
    if !start.exists() {
        return Vec::new();
    }
    let mut notes = Vec::new();
    collect_markdown_recursive(root, &start, &mut notes);
    notes.sort_by(|a, b| a.0.cmp(&b.0));
    notes
}

fn collect_markdown_recursive(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if is_skipped_top_dir(root, &path, name) {
                continue;
            }
            collect_markdown_recursive(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md")
            && let Ok(rel) = path.strip_prefix(root)
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), text));
        }
    }
}

fn is_skipped_top_dir(root: &Path, dir: &Path, name: &str) -> bool {
    dir.parent() == Some(root)
        && matches!(
            name,
            "Archive" | "Temp" | "conformance" | "zImages" | "proposals" | "sandbox"
        )
}
