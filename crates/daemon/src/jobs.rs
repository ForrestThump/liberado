//! Mechanical schedules: git snapshot, task list, event list, habit ping, inbox gate.
//!
//! These run in the daemon. They do not call a model. A reminder, when there is one, goes
//! to the reminder notifier — never the sticky chat. Task and event text comes from vault
//! markdown. See [`crate::vault_pings`].

use std::fs;
use std::path::{Path, PathBuf};

use jiff::civil::{Date, DateTime};
use liberado_common::process::std_command;
use liberado_common::{Event, UserTimezone, UtcStamp};

use crate::types::{Daemon, ReactionOutcome};

const DEFAULT_TASK_LIMIT: u32 = 10;
const DEFAULT_CAPTURE: &str = "Inbox/Capture.md";

/// Optional fields a schedule or event may set. Empty values fall back to defaults.
#[derive(Debug, Clone, Default)]
pub struct JobOptions {
    pub habit_text: Option<String>,
    pub task_limit: Option<u32>,
    pub capture_path: Option<String>,
    pub git_remote: Option<String>,
    pub git_branch: Option<String>,
    pub git_user_name: Option<String>,
    pub git_user_email: Option<String>,
}

/// One mechanical firing, with defaults already filled.
#[derive(Debug, Clone)]
pub struct JobRequest {
    pub name: String,
    pub kind: String,
    pub habit_text: Option<String>,
    pub task_limit: u32,
    pub capture_path: String,
    pub git_remote: String,
    pub git_branch: Option<String>,
    pub git_user_name: String,
    pub git_user_email: String,
}

impl JobRequest {
    /// Build from the cron event payload. `None` when the event is not a mechanical job.
    pub fn from_event(name: &str, data: &serde_json::Value) -> Option<Self> {
        let kind = data.get("job").and_then(|v| v.as_str())?;
        let text = |key: &str| data.get(key).and_then(|v| v.as_str()).map(str::to_string);
        Some(Self::from_options(
            name,
            kind,
            JobOptions {
                habit_text: text("habit_text"),
                task_limit: data
                    .get("task_limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                capture_path: text("capture_path"),
                git_remote: text("git_remote"),
                git_branch: text("git_branch"),
                git_user_name: text("git_user_name"),
                git_user_email: text("git_user_email"),
            },
        ))
    }

    pub fn from_options(name: &str, kind: &str, options: JobOptions) -> Self {
        Self {
            name: name.to_string(),
            kind: kind.to_string(),
            habit_text: options.habit_text,
            task_limit: options
                .task_limit
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_TASK_LIMIT),
            capture_path: options
                .capture_path
                .filter(|path| !path.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CAPTURE.to_string()),
            git_remote: options
                .git_remote
                .filter(|remote| !remote.trim().is_empty())
                .unwrap_or_else(|| "origin".to_string()),
            git_branch: options
                .git_branch
                .filter(|branch| !branch.trim().is_empty()),
            git_user_name: options
                .git_user_name
                .filter(|user| !user.trim().is_empty())
                .unwrap_or_else(|| "Liberado".to_string()),
            git_user_email: options
                .git_user_email
                .filter(|email| !email.trim().is_empty())
                .unwrap_or_else(|| "liberado@localhost".to_string()),
        }
    }
}

/// What the reactor should do with a mechanical result.
#[derive(Debug, PartialEq)]
pub enum JobEffect {
    /// Nothing to tell the human.
    Quiet,
    /// Send this text on the reminder channel (legacy when outbox is absent).
    Remind(String),
    /// Enqueue durable reminder rows.
    RemindRows(Vec<crate::reminders::MechanicalReminder>),
    /// The inbox has captures. Dispatch the schedule goal.
    Continue,
}

pub(crate) fn execute_on(
    root: &Path,
    job: &JobRequest,
    today: Date,
    zone: &str,
    tick: &crate::vault_pings::ReminderTick,
    outbox: Option<&liberado_outbox::Outbox>,
    durable: bool,
) -> JobEffect {
    match job.kind.as_str() {
        "git-snapshot" => git_snapshot(root, job),
        "task-ping" => JobEffect::Remind(crate::vault_pings::task_ping_message(
            root,
            &task_rows(outbox),
            job.task_limit,
            today,
        )),
        "event-ping" => {
            JobEffect::Remind(crate::vault_pings::event_ping_message(root, today, zone))
        }
        "vault-reminder-tick" => {
            vault_reminder_tick_effect(root, tick, &task_rows(outbox), durable)
        }
        "habit-ping" => match job
            .habit_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(text) => JobEffect::Remind(text.to_string()),
            None => JobEffect::Remind(format!("{} has no habit text", job.name)),
        },
        "dead-man-ping" => JobEffect::Remind(dead_man_ping_message(job, today, zone)),
        "inbox-if-present" => {
            if capture_is_empty(root, &job.capture_path) {
                JobEffect::Quiet
            } else {
                JobEffect::Continue
            }
        }
        other => JobEffect::Remind(format!("{} has unknown job '{other}'", job.name)),
    }
}

/// The task rows of the database.
///
/// A read that fails leaves the vault walk alone: the surfaces still read
/// the notes, and the lines the import took stay out of that pass.
fn task_rows(outbox: Option<&liberado_outbox::Outbox>) -> crate::vault_pings::TaskRows {
    match crate::vault_pings::TaskRows::read(outbox) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "task rows read failed");
            crate::vault_pings::TaskRows::default()
        }
    }
}

fn merge_habit_reminders(
    effect: JobEffect,
    rows: Vec<crate::vault_pings::DueReminderRow>,
) -> JobEffect {
    if rows.is_empty() {
        return effect;
    }
    let extra = rows
        .into_iter()
        .map(crate::reminders::mechanical::from_vault)
        .collect::<Vec<_>>();
    match effect {
        JobEffect::RemindRows(mut items) => {
            items.extend(extra);
            JobEffect::RemindRows(items)
        }
        JobEffect::Quiet => JobEffect::RemindRows(extra),
        other => other,
    }
}

fn vault_reminder_tick_effect(
    root: &Path,
    tick: &crate::vault_pings::ReminderTick,
    rows: &crate::vault_pings::TaskRows,
    durable: bool,
) -> JobEffect {
    if durable {
        let rows = crate::vault_pings::due_reminder_rows(root, tick, rows);
        if rows.is_empty() {
            return JobEffect::Quiet;
        }
        return JobEffect::RemindRows(
            rows.into_iter()
                .map(crate::reminders::mechanical::from_vault)
                .collect(),
        );
    }
    match crate::vault_pings::reminder_message(root, tick, rows) {
        Some(text) => JobEffect::Remind(text),
        None => JobEffect::Quiet,
    }
}

impl Daemon {
    fn attach_due_habits(
        &self,
        request: &JobRequest,
        tick: &crate::vault_pings::ReminderTick,
        effect: JobEffect,
    ) -> JobEffect {
        if request.kind != "vault-reminder-tick" || self.outbox_delivery.is_none() {
            return effect;
        }
        let Some(outbox) = self.outbox.as_ref() else {
            return effect;
        };
        let rows = match crate::vault_pings::due_habit_reminders(outbox, tick.now, &tick.zone) {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(error = %err, "habit reminder read failed");
                return effect;
            }
        };
        merge_habit_reminders(effect, rows)
    }

    /// `Some` when this event was a mechanical job and is finished.
    /// `None` when it is not mechanical, or the inbox gate found captures and the goal
    /// should dispatch.
    pub(crate) fn handle_mechanical(&self, event: &Event) -> Option<ReactionOutcome> {
        let name = crate::helpers::cron_schedule_name(&event.source).unwrap_or("job");
        let request = JobRequest::from_event(name, &event.payload.data)?;
        if request.kind == liberado_config::WEEKLY_SPENDING_JOB {
            self.spawn_weekly(crate::weekly_spending::RunMode::Send);
            return Some(ReactionOutcome::Observed);
        }
        let (today, zone) = self.mechanical_clock();
        let tick = self.reminder_tick();
        let outbox = self.outbox.as_deref();
        let durable = self.outbox.is_some() && self.outbox_delivery.is_some();
        self.record_tick_completions(&request, &tick);
        let effect = execute_on(
            self.vault.root(),
            &request,
            today,
            &zone,
            &tick,
            outbox,
            durable,
        );
        let effect = self.attach_due_habits(&request, &tick, effect);
        self.finish_mechanical(&request, event, effect)
    }

    pub(crate) fn run_startup_jobs(&self) {
        self.catch_up_weekly_spending();
        let (today, zone) = self.mechanical_clock();
        let tick = self.reminder_tick();
        let outbox = self.outbox.as_deref();
        let durable = self.outbox.is_some() && self.outbox_delivery.is_some();
        for job in &self.startup_jobs {
            self.record_tick_completions(job, &tick);
            let effect = execute_on(self.vault.root(), job, today, &zone, &tick, outbox, durable);
            let effect = self.attach_due_habits(job, &tick, effect);
            self.apply_startup_effect(job, effect);
        }
    }

    fn record_tick_completions(&self, job: &JobRequest, tick: &crate::vault_pings::ReminderTick) {
        if job.kind != "vault-reminder-tick" {
            return;
        }
        let Some(outbox) = self.outbox.as_ref() else {
            return;
        };
        if let Err(err) =
            crate::vault_pings::record_task_completions(self.vault.root(), tick, outbox)
        {
            tracing::warn!(error = %err, "task completion log failed");
        }
    }

    fn mechanical_clock(&self) -> (Date, String) {
        let zone = self
            .user_timezone
            .as_ref()
            .cloned()
            .unwrap_or_else(UserTimezone::default_zone);
        (zone.now().date(), zone.iana_name().to_string())
    }

    fn reminder_tick(&self) -> crate::vault_pings::ReminderTick {
        let zone = self
            .user_timezone
            .as_ref()
            .cloned()
            .unwrap_or_else(UserTimezone::default_zone);
        crate::vault_pings::ReminderTick {
            now: self.reminder_now(&zone),
            settings: self.vault_reminders.clone(),
            state_path: self.reminder_state_path.clone(),
            zone: zone.iana_name().to_string(),
        }
    }

    fn reminder_now(&self, zone: &UserTimezone) -> DateTime {
        match self.fixed_now {
            Some(now) => now,
            None => zone.now().datetime(),
        }
    }

    pub(crate) fn send_reminder(
        &self,
        text: &str,
        job: &JobRequest,
        catch_up: bool,
        fire_at: UtcStamp,
    ) {
        let zone = self
            .user_timezone
            .as_ref()
            .map(|tz| tz.iana_name().to_string())
            .unwrap_or_else(|| UserTimezone::default_zone().iana_name().to_string());
        let item = crate::reminders::mechanical::from_text(job, text, catch_up, fire_at, &zone);
        self.send_reminder_rows(std::slice::from_ref(&item), job, catch_up, fire_at);
    }

    pub(crate) fn send_reminder_rows(
        &self,
        items: &[crate::reminders::MechanicalReminder],
        job: &JobRequest,
        _catch_up: bool,
        fire_at: UtcStamp,
    ) {
        if let (Some(outbox), Some(delivery)) = (&self.outbox, &self.outbox_delivery) {
            let telegram_ready = self.reminder.is_some()
                || crate::reminders::TelegramReminderSender::from_env().is_some();
            if let Err(err) = crate::reminders::enqueue_mechanical(
                outbox,
                &self.reminders_config,
                delivery,
                telegram_ready,
                items,
                UtcStamp::now(),
            ) {
                tracing::warn!(error = %err, "outbox enqueue failed");
            } else {
                let _ = crate::reminders::record_schedule_fire(outbox, &job.name, fire_at);
            }
            return;
        }
        if items.len() == 1 {
            let Some(notifier) = self.reminder.clone() else {
                tracing::warn!("reminder bot is not configured; message not sent");
                return;
            };
            let text = items[0].body.clone();
            tokio::spawn(async move {
                if let Err(e) = notifier.notify(&text).await {
                    tracing::warn!(error = %e, "reminder delivery failed");
                }
            });
        }
    }
}

fn git_snapshot(root: &Path, job: &JobRequest) -> JobEffect {
    if !root.join(".git").is_dir() {
        return JobEffect::Remind(format!(
            "{}: {} is not a git repository",
            job.name,
            root.display()
        ));
    }
    let status = match git(root, job, &["status", "--porcelain"]) {
        Ok(output) => output,
        Err(error) => return JobEffect::Remind(format!("{}: {error}", job.name)),
    };
    if !status.status.success() {
        return JobEffect::Remind(format!(
            "{}: git status failed: {}",
            job.name,
            output_text(&status)
        ));
    }
    if status.stdout.iter().all(u8::is_ascii_whitespace) {
        return JobEffect::Quiet;
    }
    if let Err(error) = git_ok(root, job, &["add", "-A"]) {
        return JobEffect::Remind(format!("{}: {error}", job.name));
    }
    let message = format!(
        "vault snapshot {}",
        UtcStamp::now()
            .timestamp()
            .to_zoned(jiff::tz::TimeZone::UTC)
            .date()
    );
    if let Err(error) = git_ok(root, job, &["commit", "-m", &message]) {
        return JobEffect::Remind(format!("{}: {error}", job.name));
    }
    let spec = job
        .git_branch
        .as_deref()
        .map(|branch| format!("HEAD:refs/heads/{branch}"))
        .unwrap_or_else(|| "HEAD".to_string());
    if let Err(error) = git_ok(root, job, &["push", &job.git_remote, &spec]) {
        return JobEffect::Remind(format!(
            "{}: committed locally; push failed: {error}",
            job.name
        ));
    }
    JobEffect::Quiet
}

fn git(root: &Path, job: &JobRequest, args: &[&str]) -> Result<std::process::Output, String> {
    let safe = format!("safe.directory={}", root.display());
    let name = format!("user.name={}", job.git_user_name);
    let email = format!("user.email={}", job.git_user_email);
    std_command("git")
        .current_dir(root)
        .arg("-c")
        .arg(&safe)
        .arg("-c")
        .arg(&name)
        .arg("-c")
        .arg(&email)
        .args(args)
        .output()
        .map_err(|error| format!("git failed to start: {error}"))
}

fn git_ok(root: &Path, job: &JobRequest, args: &[&str]) -> Result<(), String> {
    let output = git(root, job, args)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("git {} failed: {}", args[0], output_text(&output)))
    }
}

fn output_text(output: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    }
    let mut chars = text.chars();
    let short: String = chars.by_ref().take(300).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

pub fn capture_is_empty(root: &Path, rel: &str) -> bool {
    let Some(path) = safe_join(root, rel) else {
        return true;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return true;
    };
    let body = match text.split_once("## Capture") {
        Some((_, after)) => after
            .split_once("\n## ")
            .map(|(section, _)| section)
            .unwrap_or(after),
        None => text.as_str(),
    };
    body.trim().is_empty()
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod jobs_tests;

#[cfg(test)]
#[path = "habit_reminder_tests.rs"]
mod habit_reminder_tests;

fn dead_man_ping_message(job: &JobRequest, today: Date, zone: &str) -> String {
    if let Some(custom) = job
        .habit_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return custom.to_string();
    }
    format!("Liberado alive ({today} {zone})")
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.trim().trim_start_matches('/');
    if rel.is_empty() || rel.contains("..") {
        return None;
    }
    Some(root.join(rel))
}
