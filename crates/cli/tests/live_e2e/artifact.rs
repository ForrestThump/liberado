//! Durable evidence for one live E2E run.
//!
//! The daemon, its vault, and its database live in a temporary directory that dies with the
//! test. A run that passes and a run that fails must both leave a record that an agent or a
//! reviewer can read without re-running anything, so every test writes into
//! `.liberado/e2e/<run-id>/<test-name>/`.
//!
//! The directory holds `report.json` (machine-readable), `summary.md` (one page), and the
//! evidence the run produced: the daemon log, the generated configuration, the vault and data
//! directories as the daemon left them, the recorded mock-LLM traffic, and the headless WebUI
//! screenshots. Nothing here fails a test; the assertions own that.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use liberado_common::UtcStamp;
use serde_json::{Value, json};

/// Report format version. A reader that does not know this number must not guess.
const SCHEMA: u32 = 1;
/// Copy caps. A live vault is tiny; a cap keeps a runaway directory from filling the disk.
const MAX_COPIED_FILES: usize = 500;
const MAX_COPIED_BYTES: u64 = 8 * 1024 * 1024;

static INDEX_LOCK: Mutex<()> = Mutex::new(());
static RUN_ID: OnceLock<String> = OnceLock::new();
static GIT_SHA: OnceLock<String> = OnceLock::new();

/// One test's evidence directory.
///
/// The report is written when the value drops, so a test that panics still leaves a record of
/// the phase that failed.
pub struct Artifact {
    name: String,
    dir: PathBuf,
    /// Set only for a real run, so `latest.txt` never escapes a test's own directory.
    run_root: Option<PathBuf>,
    started_at: UtcStamp,
    started: Instant,
    phases: RefCell<Vec<Phase>>,
    webui: RefCell<Option<Value>>,
}

struct Phase {
    name: String,
    status: &'static str,
    duration_ms: u128,
}

/// Records one phase. Dropping the guard closes the phase: `passed`, `failed` while the thread
/// is unwinding from a panic, or `skipped` when the phase never ran.
pub struct PhaseGuard<'a> {
    artifact: &'a Artifact,
    name: String,
    started: Instant,
    status: Option<&'static str>,
}

impl Artifact {
    /// Start evidence for `name` under the run directory of this process.
    pub fn begin(name: &str) -> Self {
        let root = run_root();
        let mut artifact = Self::begin_in(&root.join(run_id()), name);
        artifact.run_root = Some(root);
        artifact
    }

    /// Start evidence for `name` under `run_dir`. Tests use this to stay off process state.
    pub fn begin_in(run_dir: &Path, name: &str) -> Self {
        let dir = run_dir.join(name);
        let _ = fs::create_dir_all(&dir);
        Self {
            name: name.to_string(),
            dir,
            run_root: None,
            started_at: UtcStamp::now(),
            started: Instant::now(),
            phases: RefCell::new(Vec::new()),
            webui: RefCell::new(None),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Open a phase. The guard closes it when it drops.
    pub fn phase(&self, name: &str) -> PhaseGuard<'_> {
        PhaseGuard {
            artifact: self,
            name: name.to_string(),
            started: Instant::now(),
            status: None,
        }
    }

    /// Record what the headless WebUI phase did, including a skip and its reason.
    pub fn note_webui(&self, outcome: Value) {
        *self.webui.borrow_mut() = Some(outcome);
    }

    fn write(&self) -> std::io::Result<()> {
        let phases = self.phases.borrow();
        let status = if std::thread::panicking() || phases.iter().any(|p| p.status == "failed") {
            "failed"
        } else {
            "passed"
        };
        let evidence = list_files(&self.dir);
        let report = json!({
            "schema": SCHEMA,
            "test": self.name,
            "status": status,
            "run_id": run_id(),
            "git_sha": git_sha(),
            "host": host(),
            "started_at": self.started_at.to_rfc3339(),
            "duration_ms": self.started.elapsed().as_millis(),
            "phases": phases
                .iter()
                .map(|p| json!({ "name": p.name, "status": p.status, "duration_ms": p.duration_ms }))
                .collect::<Vec<_>>(),
            "webui": self.webui.borrow().clone(),
            "evidence": evidence,
        });
        fs::write(
            self.dir.join("report.json"),
            serde_json::to_vec_pretty(&report)?,
        )?;
        fs::write(
            self.dir.join("summary.md"),
            self.summary(status, &phases, &evidence),
        )?;
        eprintln!("live_e2e: {} {status} -> {}", self.name, self.dir.display());
        Ok(())
    }

    fn summary(&self, status: &str, phases: &[Phase], evidence: &[String]) -> String {
        let mut out = format!(
            "# {} — {status}\n\nRun `{}` on `{}`, {} ms.\n\n| Phase | Status | Time (ms) |\n| --- | --- | --- |\n",
            self.name,
            run_id(),
            host(),
            self.started.elapsed().as_millis()
        );
        for phase in phases {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                phase.name, phase.status, phase.duration_ms
            ));
        }
        out.push_str(&format!(
            "\nWebUI: {}\n\n## Evidence\n\n",
            self.webui_line()
        ));
        for file in evidence {
            out.push_str(&format!("- `{file}`\n"));
        }
        out
    }

    fn webui_line(&self) -> String {
        match self.webui.borrow().as_ref() {
            Some(outcome) => outcome.to_string(),
            None => "not part of this test".to_string(),
        }
    }
}

impl PhaseGuard<'_> {
    /// Close this phase as `skipped`. A phase that never ran is not a pass.
    pub fn skip(&mut self) {
        self.status = Some("skipped");
    }
}

impl Drop for PhaseGuard<'_> {
    fn drop(&mut self) {
        let status = self.status.unwrap_or(if std::thread::panicking() {
            "failed"
        } else {
            "passed"
        });
        self.artifact.phases.borrow_mut().push(Phase {
            name: self.name.clone(),
            status,
            duration_ms: self.started.elapsed().as_millis(),
        });
    }
}

impl Drop for Artifact {
    fn drop(&mut self) {
        let _ = self.write();
        let _ = write_index(&self.name, &self.dir, self.run_root.as_deref());
    }
}

/// Copy what a daemon left behind into `dir`. Called from `LiveDaemon::drop`, after the child
/// process is killed, so the temporary root can disappear without taking the evidence with it.
pub fn capture_daemon(dir: &Path, daemon: &super::LiveDaemon) {
    let _ = fs::create_dir_all(dir);
    let _ = fs::copy(&daemon.stderr_log, dir.join("daemon.stderr.log"));
    let mut budget = CopyBudget { files: 0, bytes: 0 };
    copy_tree(&daemon.config_dir, &dir.join("config"), &mut budget);
    copy_tree(&daemon.vault_dir, &dir.join("vault"), &mut budget);
    copy_tree(&daemon.data_dir, &dir.join("data"), &mut budget);
    let requests = daemon.mock_llm.requests.lock().map(|rows| rows.clone());
    if let Ok(requests) = requests {
        let body = json!({ "requests": requests });
        let _ = fs::write(
            dir.join("llm-requests.json"),
            serde_json::to_vec_pretty(&body).unwrap_or_default(),
        );
    }
}

struct CopyBudget {
    files: usize,
    bytes: u64,
}

/// Copy a directory tree, skipping dot-directories and stopping at the caps.
fn copy_tree(src: &Path, dst: &Path, budget: &mut CopyBudget) {
    if budget.files >= MAX_COPIED_FILES || budget.bytes >= MAX_COPIED_BYTES {
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    let _ = fs::create_dir_all(dst);
    for entry in entries.flatten() {
        if budget.files >= MAX_COPIED_FILES || budget.bytes >= MAX_COPIED_BYTES {
            return;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let target = dst.join(&name);
        if path.is_dir() {
            copy_tree(&path, &target, budget);
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_COPIED_BYTES - budget.bytes {
            continue;
        }
        if fs::copy(&path, &target).is_ok() {
            budget.files += 1;
            budget.bytes += meta.len();
        }
    }
}

/// Every evidence file under `dir`, as slash-separated relative paths, without the report.
fn list_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk_files(dir, dir, &mut out);
    out.sort();
    out
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_files(root, &path, out);
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative != "report.json" && relative != "summary.md" {
            out.push(relative);
        }
    }
}

/// Add or replace this test's row in `<run>/index.json` and point `latest.txt` at the run.
fn write_index(name: &str, test_dir: &Path, root: Option<&Path>) -> std::io::Result<()> {
    let _guard = INDEX_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let run_dir = test_dir.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(run_dir)?;
    upsert_entry(
        &run_dir.join("index.json"),
        json!({ "name": name, "dir": name, "report": format!("{name}/report.json") }),
    )?;
    if let Some(root) = root {
        let _ = fs::write(root.join("latest.txt"), run_id());
    }
    Ok(())
}

fn upsert_entry(path: &Path, entry: Value) -> std::io::Result<()> {
    let mut tests: Vec<Value> = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value["tests"].as_array().cloned())
        .unwrap_or_default();
    let name = entry["name"].clone();
    tests.retain(|row| row["name"] != name);
    tests.push(entry);
    let index = json!({
        "schema": SCHEMA,
        "run_id": run_id(),
        "git_sha": git_sha(),
        "host": host(),
        "tests": tests,
    });
    fs::write(path, serde_json::to_vec_pretty(&index)?)
}

fn run_root() -> PathBuf {
    match std::env::var("LIBERADO_E2E_ARTIFACT_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => super::workspace_root().join(".liberado").join("e2e"),
    }
}

fn run_id() -> &'static str {
    RUN_ID.get_or_init(|| {
        format!(
            "{}-{}",
            UtcStamp::now().strftime("%Y%m%dT%H%M%SZ"),
            git_sha()
        )
    })
}

fn git_sha() -> &'static str {
    GIT_SHA.get_or_init(|| {
        let output = Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .current_dir(super::workspace_root())
            .output();
        match output {
            Ok(out) if out.status.success() => {
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
            _ => "nogit".to_string(),
        }
    })
}

fn host() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn read_report(dir: &Path) -> Value {
        serde_json::from_slice(&fs::read(dir.join("report.json")).unwrap()).unwrap()
    }

    #[test]
    fn a_passed_phase_yields_a_passed_report() {
        let run = tempfile::tempdir().unwrap();
        let artifact = Artifact::begin_in(run.path(), "passed-case");
        {
            let _phase = artifact.phase("only");
        }
        let dir = artifact.dir().to_path_buf();
        drop(artifact);

        let report = read_report(&dir);
        assert_eq!(report["status"], "passed");
        assert_eq!(report["phases"][0]["name"], "only");
        assert_eq!(report["phases"][0]["status"], "passed");
    }

    #[test]
    fn a_panicking_phase_yields_a_failed_report_and_names_the_phase() {
        let run = tempfile::tempdir().unwrap();
        let artifact = Artifact::begin_in(run.path(), "panicking-case");
        let dir = artifact.dir().to_path_buf();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let _phase = artifact.phase("boom");
            panic!("phase failed on purpose");
        }));
        assert!(outcome.is_err());
        drop(artifact);

        let report = read_report(&dir);
        assert_eq!(report["status"], "failed");
        assert_eq!(report["phases"][0]["name"], "boom");
        assert_eq!(report["phases"][0]["status"], "failed");
    }

    #[test]
    fn a_skipped_phase_is_not_a_pass_and_does_not_fail_the_run() {
        let run = tempfile::tempdir().unwrap();
        let artifact = Artifact::begin_in(run.path(), "skipped-case");
        {
            let mut phase = artifact.phase("live_webui");
            phase.skip();
        }
        let dir = artifact.dir().to_path_buf();
        drop(artifact);

        let report = read_report(&dir);
        assert_eq!(report["status"], "passed", "a skip must not fail the run");
        assert_eq!(
            report["phases"][0]["status"], "skipped",
            "a phase that never ran must not be reported as passed"
        );
    }

    #[test]
    fn the_report_lists_evidence_and_omits_itself() {
        let run = tempfile::tempdir().unwrap();
        let artifact = Artifact::begin_in(run.path(), "evidence-case");
        fs::write(artifact.dir().join("daemon.stderr.log"), "log\n").unwrap();
        fs::create_dir_all(artifact.dir().join("webui")).unwrap();
        fs::write(artifact.dir().join("webui/shot.png"), "png").unwrap();
        // A stale report must not list itself as evidence.
        fs::write(artifact.dir().join("report.json"), "{}").unwrap();
        fs::write(artifact.dir().join("summary.md"), "old").unwrap();
        let dir = artifact.dir().to_path_buf();
        drop(artifact);

        let evidence = read_report(&dir)["evidence"].clone();
        assert_eq!(
            evidence,
            json!(["daemon.stderr.log", "webui/shot.png"]),
            "evidence must be sorted, slash-separated, and must not list the report"
        );
    }

    #[test]
    fn the_index_keeps_one_row_per_test() {
        let run = tempfile::tempdir().unwrap();
        let path = run.path().join("index.json");
        upsert_entry(&path, json!({ "name": "a", "dir": "a" })).unwrap();
        upsert_entry(&path, json!({ "name": "b", "dir": "b" })).unwrap();
        upsert_entry(&path, json!({ "name": "a", "dir": "a" })).unwrap();

        let index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let names: Vec<_> = index["tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["b", "a"], "a repeated test must not add a row");
    }

    #[test]
    fn the_copy_skips_dot_directories_and_stops_at_the_file_cap() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        fs::create_dir_all(src.path().join(".git")).unwrap();
        fs::write(src.path().join(".git/HEAD"), "ref").unwrap();
        fs::write(src.path().join("Inbox.md"), "- [x] Call dentist\n").unwrap();
        let mut budget = CopyBudget { files: 0, bytes: 0 };
        copy_tree(src.path(), dst.path(), &mut budget);

        assert!(dst.path().join("Inbox.md").is_file());
        assert!(
            !dst.path().join(".git").exists(),
            "dot-directories are noise, not evidence"
        );

        let mut capped = CopyBudget {
            files: MAX_COPIED_FILES,
            bytes: 0,
        };
        copy_tree(src.path(), &dst.path().join("capped"), &mut capped);
        assert!(
            !dst.path().join("capped").exists(),
            "a spent budget must copy nothing"
        );
    }
}
