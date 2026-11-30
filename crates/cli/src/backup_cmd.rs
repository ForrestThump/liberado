//! `liberado backup`, `liberado restore`, and `liberado export`.
//!
//! - `backup <dest>`: writes a plain, `restic`/`borg`-friendly snapshot directory containing a
//!   consistent SQLite `VACUUM INTO` snapshot of `liberado.db`, all other `<data_dir>` state
//!   files, SHA-256 checksums, and the vault's git HEAD reference in `manifest.json`.
//! - `restore <src>`: verifies every checksum in `manifest.json` before touching `<data_dir>`,
//!   refuses to overwrite a non-empty target unless `--force` is passed, and restores all files.
//! - `export <dest>`: exports plain, zero-lock-in files — conversations as Markdown under
//!   `conversations/*.md`, vault approval proposals as `approvals.csv`, and outbox rows as
//!   `outbox.csv`.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

use liberado_common::UtcStamp;
use liberado_common::process::std_command;
use liberado_outbox::{DB_FILE, Outbox};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MANIFEST_FILE: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupFileEntry {
    pub rel_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultGitRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupManifest {
    pub format_version: u32,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault_git: Option<VaultGitRef>,
    pub files: Vec<BackupFileEntry>,
}

pub fn run_backup(
    args: &mut impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (dest, data_dir, vault) = parse_io_args(args, "backup")?;
    let manifest = create_backup(&data_dir, vault.as_deref(), &dest)?;
    print_backup_result(&dest, &manifest);
    Ok(())
}

pub fn run_restore(
    args: &mut impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (src, target, force) = parse_restore_args(args)?;
    let manifest = restore_backup(&src, &target, force)?;
    print_restore_result(&target, &manifest);
    Ok(())
}

pub fn run_export(
    args: &mut impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (dest, data_dir, vault) = parse_io_args(args, "export")?;
    let summary = export_plain_files(&data_dir, vault.as_deref(), &dest)?;
    println!(
        "Exported {} conversations, {} approval rows, {} outbox rows to {}",
        summary.conversations,
        summary.approvals,
        summary.outbox_rows,
        dest.display()
    );
    Ok(())
}

struct IoArgs {
    dest: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    vault: Option<PathBuf>,
}

fn parse_io_args(
    args: &mut impl Iterator<Item = String>,
    cmd: &str,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let mut parsed = IoArgs {
        dest: None,
        data_dir: None,
        vault: None,
    };
    while let Some(arg) = args.next() {
        apply_io_token(&mut parsed, args, cmd, &arg)?;
    }
    finish_io_args(parsed, cmd)
}

fn apply_io_token(
    parsed: &mut IoArgs,
    args: &mut impl Iterator<Item = String>,
    cmd: &str,
    arg: &str,
) -> Result<(), String> {
    match arg {
        "--data-dir" => set_optional_path(&mut parsed.data_dir, args, "--data-dir"),
        "--vault" => set_optional_path(&mut parsed.vault, args, "--vault"),
        other => accept_io_dest(parsed, cmd, other),
    }
}

fn set_optional_path(
    slot: &mut Option<PathBuf>,
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<(), String> {
    *slot = Some(PathBuf::from(next_flag_val(args, flag)?));
    Ok(())
}

fn accept_io_dest(parsed: &mut IoArgs, cmd: &str, arg: &str) -> Result<(), String> {
    if arg.starts_with('-') || parsed.dest.is_some() {
        return Err(format!(
            "unknown argument '{arg}'\nusage: liberado {cmd} <dest> [--data-dir <path>] [--vault <path>]"
        ));
    }
    parsed.dest = Some(PathBuf::from(arg));
    Ok(())
}

fn finish_io_args(
    parsed: IoArgs,
    cmd: &str,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let dest = parsed.dest.ok_or_else(|| {
        format!("usage: liberado {cmd} <dest> [--data-dir <path>] [--vault <path>]")
    })?;
    let data_dir = parsed.data_dir.unwrap_or_else(liberado_config::data_dir);
    Ok((dest, data_dir, parsed.vault.or_else(resolve_default_vault)))
}

struct RestoreArgs {
    src: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    force: bool,
}

fn parse_restore_args(
    args: &mut impl Iterator<Item = String>,
) -> Result<(PathBuf, PathBuf, bool), String> {
    let mut parsed = RestoreArgs {
        src: None,
        data_dir: None,
        force: false,
    };
    while let Some(arg) = args.next() {
        apply_restore_token(&mut parsed, args, &arg)?;
    }
    finish_restore_args(parsed)
}

fn apply_restore_token(
    parsed: &mut RestoreArgs,
    args: &mut impl Iterator<Item = String>,
    arg: &str,
) -> Result<(), String> {
    if arg == "--force" {
        parsed.force = true;
        return Ok(());
    }
    if arg == "--data-dir" {
        return set_optional_path(&mut parsed.data_dir, args, "--data-dir");
    }
    accept_restore_src(parsed, arg)
}

fn accept_restore_src(parsed: &mut RestoreArgs, arg: &str) -> Result<(), String> {
    if arg.starts_with('-') || parsed.src.is_some() {
        return Err(format!(
            "unknown argument '{arg}'\nusage: liberado restore <src> [--data-dir <path>] [--force]"
        ));
    }
    parsed.src = Some(PathBuf::from(arg));
    Ok(())
}

fn finish_restore_args(parsed: RestoreArgs) -> Result<(PathBuf, PathBuf, bool), String> {
    let src = parsed
        .src
        .ok_or("usage: liberado restore <src> [--data-dir <path>] [--force]")?;
    let target = parsed.data_dir.unwrap_or_else(liberado_config::data_dir);
    Ok((src, target, parsed.force))
}

fn print_backup_result(dest: &Path, manifest: &BackupManifest) {
    println!(
        "Backup written to {} ({} files)",
        dest.display(),
        manifest.files.len()
    );
    print_vault_git("Vault git ref", manifest.vault_git.as_ref());
}

fn print_restore_result(target: &Path, manifest: &BackupManifest) {
    println!(
        "Restored {} files into {}",
        manifest.files.len(),
        target.display()
    );
    print_vault_git("Recorded vault git ref", manifest.vault_git.as_ref());
}

fn print_vault_git(label: &str, git: Option<&VaultGitRef>) {
    let Some(git) = git else {
        return;
    };
    let Some(sha) = &git.head_sha else {
        return;
    };
    println!(
        "{label}: {sha} (branch={}, dirty={})",
        git.branch.as_deref().unwrap_or("detached"),
        git.dirty
    );
}

fn next_flag_val(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn resolve_default_vault() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("LIBERADO_VAULT")
        && !path.trim().is_empty()
    {
        return Some(PathBuf::from(path));
    }
    liberado_config::load_config(None)
        .ok()
        .map(|(cfg, _)| cfg.topology.vault_path)
        .filter(|p| !p.as_os_str().is_empty())
}

// ── Backup & restore core ────────────────────────────────────────────────────

pub fn create_backup(
    data_dir: &Path,
    vault_path: Option<&Path>,
    dest: &Path,
) -> Result<BackupManifest, String> {
    if !data_dir.is_dir() {
        return Err(format!(
            "data directory does not exist: {}",
            data_dir.display()
        ));
    }
    ensure_dest_outside_data_dir(data_dir, dest)?;
    fs::create_dir_all(dest).map_err(|e| format!("failed to create backup dir: {e}"))?;

    let data_out = dest.join("data");
    let stage = create_sibling_dir(&data_out, "backup-stage")?;
    let res = stage_backup_snapshot(data_dir, vault_path, dest, &stage, &data_out);
    if res.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    res
}

fn stage_backup_snapshot(
    data_dir: &Path,
    vault_path: Option<&Path>,
    dest: &Path,
    stage: &Path,
    data_out: &Path,
) -> Result<BackupManifest, String> {
    let db_src = data_dir.join(DB_FILE);
    if db_src.is_file() {
        let outbox = Outbox::open(&db_src).map_err(|e| format!("failed to open outbox: {e}"))?;
        outbox
            .backup_to(&stage.join(DB_FILE))
            .map_err(|e| format!("sqlite backup failed: {e}"))?;
    }

    copy_data_dir_excluding_sqlite(data_dir, data_dir, stage)?;

    let mut files = Vec::new();
    collect_manifest_entries(stage, stage, &mut files)?;
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    let vault_git = vault_path.and_then(inspect_vault_git);
    let manifest = BackupManifest {
        format_version: MANIFEST_VERSION,
        created_at: UtcStamp::now().to_rfc3339(),
        vault_path: vault_path.map(|p| p.display().to_string()),
        vault_git,
        files,
    };
    let encoded = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("failed to serialize manifest: {e}"))?;

    swap_dir_atomically(stage, data_out)?;
    fs::write(dest.join(MANIFEST_FILE), encoded)
        .map_err(|e| format!("failed to write manifest: {e}"))?;
    Ok(manifest)
}

fn ensure_dest_outside_data_dir(data_dir: &Path, dest: &Path) -> Result<(), String> {
    let canon_data = fs::canonicalize(data_dir)
        .map_err(|e| format!("failed to resolve {}: {e}", data_dir.display()))?;
    let resolved_dest = resolve_target_path(dest)?;
    if resolved_dest.starts_with(&canon_data) {
        return Err(format!(
            "backup destination {} must not be inside data directory {}",
            dest.display(),
            data_dir.display()
        ));
    }
    Ok(())
}

fn resolve_target_path(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("failed to resolve current directory: {e}"))?
            .join(path)
    };
    let mut existing = abs.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut base = if existing.exists() {
        fs::canonicalize(existing)
            .map_err(|e| format!("failed to resolve {}: {e}", existing.display()))?
    } else {
        existing.to_path_buf()
    };
    for part in tail.into_iter().rev() {
        if part == ".." {
            base.pop();
        } else if part != "." {
            base.push(part);
        }
    }
    Ok(base)
}

fn copy_data_dir_excluding_sqlite(
    root: &Path,
    current: &Path,
    dest_root: &Path,
) -> Result<(), String> {
    let entries =
        fs::read_dir(current).map_err(|e| format!("failed to read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
        let ft = entry
            .file_type()
            .map_err(|e| format!("file type error: {e}"))?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| format!("path strip error: {e}"))?;
        if is_sqlite_live_file(rel) {
            continue;
        }
        let target = dest_root.join(rel);
        if ft.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("failed to create {}: {e}", target.display()))?;
            copy_data_dir_excluding_sqlite(root, &path, dest_root)?;
        } else if ft.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
            fs::copy(&path, &target)
                .map_err(|e| format!("failed to copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn is_sqlite_live_file(rel: &Path) -> bool {
    matches!(
        rel.to_str(),
        Some("liberado.db" | "liberado.db-wal" | "liberado.db-shm")
    )
}

fn collect_manifest_entries(
    root: &Path,
    current: &Path,
    out: &mut Vec<BackupFileEntry>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(current).map_err(|e| format!("failed to read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_manifest_entries(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("path strip error: {e}"))?;
            let bytes =
                fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            out.push(BackupFileEntry {
                rel_path: normalize_rel_path(rel),
                bytes: bytes.len() as u64,
                sha256: sha256_hex(&bytes),
            });
        }
    }
    Ok(())
}

fn normalize_rel_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn inspect_vault_git(vault: &Path) -> Option<VaultGitRef> {
    let head = git_trimmed(vault, &["rev-parse", "HEAD"])?;
    let branch = git_trimmed(vault, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let status = git_trimmed(vault, &["status", "--porcelain"]).unwrap_or_default();
    Some(VaultGitRef {
        head_sha: Some(head),
        branch,
        dirty: !status.is_empty(),
    })
}

fn git_trimmed(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn restore_backup(
    src: &Path,
    target_data_dir: &Path,
    force: bool,
) -> Result<BackupManifest, String> {
    let manifest_raw = fs::read_to_string(src.join(MANIFEST_FILE))
        .map_err(|e| format!("failed to read {MANIFEST_FILE}: {e}"))?;
    let manifest: BackupManifest =
        serde_json::from_str(&manifest_raw).map_err(|e| format!("invalid {MANIFEST_FILE}: {e}"))?;
    if manifest.format_version != MANIFEST_VERSION {
        return Err(format!(
            "unsupported backup format_version {}",
            manifest.format_version
        ));
    }

    let data_src = src.join("data");
    verify_backup_files(&data_src, &manifest.files)?;
    ensure_target_ready(target_data_dir, force)?;

    let stage = create_sibling_dir(target_data_dir, "restore-stage")?;
    let staged = stage_restore_files(&data_src, &stage, &manifest.files);
    if let Err(err) = staged {
        let _ = fs::remove_dir_all(&stage);
        return Err(err);
    }
    if let Err(err) = swap_dir_atomically(&stage, target_data_dir) {
        let _ = fs::remove_dir_all(&stage);
        return Err(err);
    }
    Ok(manifest)
}

fn stage_restore_files(
    data_src: &Path,
    stage: &Path,
    files: &[BackupFileEntry],
) -> Result<(), String> {
    for entry in files {
        let rel = safe_rel_path(&entry.rel_path)?;
        let from = data_src.join(&rel);
        let to = stage.join(&rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::copy(&from, &to).map_err(|e| format!("failed to restore {}: {e}", entry.rel_path))?;
    }
    Ok(())
}

fn sibling_temp_path(target: &Path, label: &str) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".liberado-{label}-{}-{seq}", std::process::id()))
}

fn create_sibling_dir(target: &Path, label: &str) -> Result<PathBuf, String> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let dir = sibling_temp_path(target, label);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Replace `target` with `stage` atomically: move any existing `target` aside first (carrying
/// away stale files and SQLite `-wal`/`-shm` sidecars together), move `stage` into place, and
/// roll back if the replacement rename fails.
fn swap_dir_atomically(stage: &Path, target: &Path) -> Result<(), String> {
    let prev = if target.exists() {
        let backup = sibling_temp_path(target, "prev");
        fs::rename(target, &backup)
            .map_err(|e| format!("failed to move existing {} aside: {e}", target.display()))?;
        Some(backup)
    } else {
        None
    };

    if let Err(err) = fs::rename(stage, target) {
        if let Some(ref backup) = prev {
            let _ = fs::rename(backup, target);
        }
        return Err(format!(
            "failed to move staged dir into {}: {err}",
            target.display()
        ));
    }

    if let Some(backup) = prev {
        let _ = fs::remove_dir_all(backup);
    }
    Ok(())
}

fn verify_backup_files(data_src: &Path, files: &[BackupFileEntry]) -> Result<(), String> {
    for entry in files {
        let rel = safe_rel_path(&entry.rel_path)?;
        let path = data_src.join(&rel);
        let bytes = fs::read(&path)
            .map_err(|e| format!("missing backup file '{}': {e}", entry.rel_path))?;
        let actual = sha256_hex(&bytes);
        if actual != entry.sha256 {
            return Err(format!(
                "checksum mismatch for '{}': expected {}, got {actual}",
                entry.rel_path, entry.sha256
            ));
        }
    }
    Ok(())
}

fn safe_rel_path(raw: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            _ => return Err(format!("unsafe relative path in manifest: '{raw}'")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("empty relative path in manifest".into());
    }
    Ok(out)
}

fn ensure_target_ready(target: &Path, force: bool) -> Result<(), String> {
    if target.exists() {
        let non_empty = fs::read_dir(target)
            .map_err(|e| format!("failed to inspect {}: {e}", target.display()))?
            .next()
            .is_some();
        if non_empty && !force {
            return Err(format!(
                "target directory {} is not empty (pass --force to overwrite)",
                target.display()
            ));
        }
    }
    Ok(())
}

// ── Plain-file export (conversations Markdown + approvals/outbox CSV) ────────

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ExportSummary {
    pub conversations: usize,
    pub approvals: usize,
    pub outbox_rows: usize,
}

pub fn export_plain_files(
    data_dir: &Path,
    vault_path: Option<&Path>,
    dest: &Path,
) -> Result<ExportSummary, String> {
    fs::create_dir_all(dest).map_err(|e| format!("failed to create export dir: {e}"))?;
    let conversations = export_conversations(data_dir, &dest.join("conversations"))?;
    let approvals = export_approvals_csv(vault_path, &dest.join("approvals.csv"))?;
    let outbox_rows = export_outbox_csv(data_dir, &dest.join("outbox.csv"))?;
    Ok(ExportSummary {
        conversations,
        approvals,
        outbox_rows,
    })
}

fn export_conversations(data_dir: &Path, out_dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("failed to create conversations dir: {e}"))?;
    let sessions_dir = data_dir.join("sessions");
    if !sessions_dir.is_dir() {
        return Ok(0);
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(&sessions_dir)
        .map_err(|e| format!("failed to read sessions dir: {e}"))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    paths.sort();

    let mut exported = 0;
    for path in paths {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session");
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let markdown = render_session_markdown(stem, &raw);
        fs::write(out_dir.join(format!("{stem}.md")), markdown)
            .map_err(|e| format!("failed to write exported conversation {stem}.md: {e}"))?;
        exported += 1;
    }
    Ok(exported)
}

fn render_session_markdown(fallback_id: &str, jsonl: &str) -> String {
    let mut title = fallback_id.to_string();
    let mut session_id = fallback_id.to_string();
    let mut created_at = String::new();
    let mut turns: Vec<(String, String)> = Vec::new();

    for line in jsonl.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match val.get("kind").and_then(|k| k.as_str()) {
            Some("header") => {
                if let Some(id) = val.get("id").and_then(|v| v.as_str()) {
                    session_id = id.to_string();
                }
                if let Some(t) = val
                    .get("title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    title = t.to_string();
                }
                if let Some(ts) = val.get("created_at").and_then(|v| v.as_str()) {
                    created_at = ts.to_string();
                }
            }
            Some("node") => {
                if let Some((role, text)) = extract_node_turn(&val) {
                    turns.push((role, text));
                }
            }
            _ => {}
        }
    }

    let mut md = format!("# {title}\n\n- Session: `{session_id}`\n");
    if !created_at.is_empty() {
        md.push_str(&format!("- Created: `{created_at}`\n"));
    }
    md.push('\n');
    for (role, text) in turns {
        md.push_str(&format!("## {role}\n\n{text}\n\n"));
    }
    md
}

fn extract_node_turn(val: &serde_json::Value) -> Option<(String, String)> {
    let msg = val.get("message")?;
    let role = msg
        .get("role")
        .and_then(|r| r.as_str())
        .unwrap_or("message")
        .to_string();
    let content = match msg.get("content") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if content.trim().is_empty() {
        return None;
    }
    Some((role, content))
}

fn export_approvals_csv(vault_path: Option<&Path>, dest_csv: &Path) -> Result<usize, String> {
    let mut file =
        fs::File::create(dest_csv).map_err(|e| format!("failed to create approvals.csv: {e}"))?;
    writeln!(file, "id,status,created_at,title,file")
        .map_err(|e| format!("failed to write approvals.csv header: {e}"))?;
    let Some(proposals_dir) = vault_path.map(|v| v.join("proposals")) else {
        return Ok(0);
    };
    if !proposals_dir.is_dir() {
        return Ok(0);
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&proposals_dir)
        .map_err(|e| format!("failed to read proposals dir: {e}"))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    files.sort();

    let mut count = 0;
    for path in files {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let raw = fs::read_to_string(&path).unwrap_or_default();
        let (status, created_at, title) = parse_frontmatter_summary(&raw);
        let rel_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        writeln!(
            file,
            "{},{},{},{},{}",
            csv_cell(&id),
            csv_cell(&status),
            csv_cell(&created_at),
            csv_cell(&title),
            csv_cell(&rel_name),
        )
        .map_err(|e| format!("failed to write approvals.csv row: {e}"))?;
        count += 1;
    }
    Ok(count)
}

fn parse_frontmatter_summary(raw: &str) -> (String, String, String) {
    let mut status = String::new();
    let mut created_at = String::new();
    let mut title = String::new();
    let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
    else {
        return (status, created_at, title);
    };
    for line in rest.lines() {
        if line.trim() == "---" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            match k.trim() {
                "status" => status = val,
                "created_at" | "created" => created_at = val,
                "title" | "summary" => title = val,
                _ => {}
            }
        }
    }
    (status, created_at, title)
}

fn export_outbox_csv(data_dir: &Path, dest_csv: &Path) -> Result<usize, String> {
    let mut file =
        fs::File::create(dest_csv).map_err(|e| format!("failed to create outbox.csv: {e}"))?;
    writeln!(file, "id,state,channel,attempts,created_at,title")
        .map_err(|e| format!("failed to write outbox.csv header: {e}"))?;
    let db_path = data_dir.join(DB_FILE);
    if !db_path.is_file() {
        return Ok(0);
    }
    let outbox = Outbox::open(&db_path).map_err(|e| format!("failed to open outbox: {e}"))?;
    let rows = outbox
        .list_visible(10_000)
        .map_err(|e| format!("failed to list outbox: {e}"))?;
    for row in &rows {
        writeln!(
            file,
            "{},{},{},{},{},{}",
            row.id,
            csv_cell(&row.state),
            csv_cell(&row.channel),
            row.attempts,
            csv_cell(&row.created_at),
            csv_cell(&row.title),
        )
        .map_err(|e| format!("failed to write outbox.csv row: {e}"))?;
    }
    Ok(rows.len())
}

fn csv_cell(raw: &str) -> String {
    if raw.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use liberado_outbox::{NewReminder, OutboxSource, REMINDER};

    #[test]
    fn backup_verify_and_restore_round_trips_sqlite_and_detects_tampering() {
        let src = tempfile::tempdir().unwrap();
        let snap = tempfile::tempdir().unwrap();
        let restored = tempfile::tempdir().unwrap();

        let outbox = Outbox::open(&src.path().join(DB_FILE)).unwrap();
        let now = UtcStamp::now();
        outbox
            .enqueue(
                &NewReminder {
                    idempotency_key: "bk-1".into(),
                    channel: "telegram".into(),
                    target: "chat".into(),
                    title: "Backup test".into(),
                    body: "Body".into(),
                    due_at: now,
                    catch_up: false,
                    kind: Some(REMINDER.into()),
                    source: Some(OutboxSource::Schedule {
                        name: "alive".into(),
                    }),
                },
                now,
            )
            .unwrap();
        fs::create_dir_all(src.path().join("sessions")).unwrap();
        fs::write(
            src.path().join("sessions/chat-1.jsonl"),
            "{\"kind\":\"header\",\"id\":\"chat-1\",\"title\":\"Daily check-in\"}\n",
        )
        .unwrap();

        let manifest = create_backup(src.path(), None, snap.path()).unwrap();
        assert!(manifest.files.iter().any(|f| f.rel_path == "liberado.db"));
        assert!(
            manifest
                .files
                .iter()
                .any(|f| f.rel_path == "sessions/chat-1.jsonl")
        );

        restore_backup(snap.path(), restored.path(), false).unwrap();
        let reopened = Outbox::open(&restored.path().join(DB_FILE)).unwrap();
        assert_eq!(reopened.counts(now).unwrap().pending, 1);
        assert!(restored.path().join("sessions/chat-1.jsonl").is_file());

        // Non-empty target refused without --force.
        let err = restore_backup(snap.path(), restored.path(), false).unwrap_err();
        assert!(err.contains("--force"));

        // Tampering with a backed-up file fails checksum verification.
        fs::write(snap.path().join("data/sessions/chat-1.jsonl"), "corrupted").unwrap();
        let fresh = tempfile::tempdir().unwrap();
        let err = restore_backup(snap.path(), fresh.path(), false).unwrap_err();
        assert!(err.contains("checksum mismatch"));
    }

    #[test]
    fn second_backup_drops_deleted_files_and_rejects_dest_inside_data_dir() {
        let src = tempfile::tempdir().unwrap();
        let snap = tempfile::tempdir().unwrap();
        fs::write(src.path().join("keep.txt"), "keep").unwrap();
        fs::write(src.path().join("obsolete.txt"), "old").unwrap();

        let first = create_backup(src.path(), None, snap.path()).unwrap();
        assert!(first.files.iter().any(|f| f.rel_path == "obsolete.txt"));

        fs::remove_file(src.path().join("obsolete.txt")).unwrap();
        let second = create_backup(src.path(), None, snap.path()).unwrap();
        assert!(second.files.iter().any(|f| f.rel_path == "keep.txt"));
        assert!(!second.files.iter().any(|f| f.rel_path == "obsolete.txt"));
        assert!(!snap.path().join("data/obsolete.txt").exists());

        // Destination inside data_dir (including via ..) must be refused.
        let nested = src.path().join("sub/snap");
        let err = create_backup(src.path(), None, &nested).unwrap_err();
        assert!(err.contains("must not be inside"));
    }

    #[test]
    fn force_restore_replaces_existing_dir_without_stale_wal_or_extra_files() {
        let src = tempfile::tempdir().unwrap();
        let snap = tempfile::tempdir().unwrap();
        let live = tempfile::tempdir().unwrap();

        let outbox = Outbox::open(&src.path().join(DB_FILE)).unwrap();
        let now = UtcStamp::now();
        outbox
            .enqueue(
                &NewReminder {
                    idempotency_key: "snap-1".into(),
                    channel: "telegram".into(),
                    target: "chat".into(),
                    title: "Clean snapshot".into(),
                    body: String::new(),
                    due_at: now,
                    catch_up: false,
                    kind: Some(REMINDER.into()),
                    source: None,
                },
                now,
            )
            .unwrap();
        drop(outbox);

        create_backup(src.path(), None, snap.path()).unwrap();

        // Populate live target with stale WAL/SHM and an unrelated stale file.
        fs::write(live.path().join("liberado.db"), b"old-db").unwrap();
        fs::write(live.path().join("liberado.db-wal"), b"stale-wal-bytes").unwrap();
        fs::write(live.path().join("liberado.db-shm"), b"stale-shm-bytes").unwrap();
        fs::write(live.path().join("stale-extra.txt"), "should-disappear").unwrap();

        restore_backup(snap.path(), live.path(), true).unwrap();
        assert!(!live.path().join("liberado.db-wal").exists());
        assert!(!live.path().join("liberado.db-shm").exists());
        assert!(!live.path().join("stale-extra.txt").exists());
        let reopened = Outbox::open(&live.path().join(DB_FILE)).unwrap();
        assert_eq!(reopened.counts(now).unwrap().pending, 1);

        // Corrupt backup must leave the live target completely untouched.
        fs::write(snap.path().join("data/liberado.db"), b"tampered").unwrap();
        assert!(restore_backup(snap.path(), live.path(), true).is_err());
        let still_ok = Outbox::open(&live.path().join(DB_FILE)).unwrap();
        assert_eq!(still_ok.counts(now).unwrap().pending, 1);
    }

    #[test]
    fn export_writes_markdown_conversations_and_csv_tables() {
        let data = tempfile::tempdir().unwrap();
        let vault = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        fs::create_dir_all(data.path().join("sessions")).unwrap();
        fs::write(
            data.path().join("sessions/s1.jsonl"),
            concat!(
                "{\"kind\":\"header\",\"id\":\"s1\",\"title\":\"Morning Plan\",\"created_at\":\"2026-11-29T14:00:00Z\"}\n",
                "{\"kind\":\"node\",\"message\":{\"role\":\"user\",\"content\":\"What is on my plate?\"}}\n",
                "{\"kind\":\"node\",\"message\":{\"role\":\"assistant\",\"content\":\"Two tasks due today.\"}}\n"
            ),
        )
        .unwrap();

        fs::create_dir_all(vault.path().join("proposals")).unwrap();
        fs::write(
            vault.path().join("proposals/prop-1.md"),
            "---\nstatus: approved\ncreated_at: 2026-11-29T12:00:00Z\ntitle: \"Update inbox, clean\"\n---\nBody\n",
        )
        .unwrap();

        let outbox = Outbox::open(&data.path().join(DB_FILE)).unwrap();
        let now = UtcStamp::now();
        outbox
            .enqueue(
                &NewReminder {
                    idempotency_key: "exp-1".into(),
                    channel: "telegram".into(),
                    target: "chat".into(),
                    title: "Pay water bill".into(),
                    body: "Due Friday".into(),
                    due_at: now,
                    catch_up: false,
                    kind: Some(REMINDER.into()),
                    source: None,
                },
                now,
            )
            .unwrap();

        let summary = export_plain_files(data.path(), Some(vault.path()), out.path()).unwrap();
        assert_eq!(
            summary,
            ExportSummary {
                conversations: 1,
                approvals: 1,
                outbox_rows: 1,
            }
        );

        let md = fs::read_to_string(out.path().join("conversations/s1.md")).unwrap();
        assert!(md.contains("# Morning Plan"));
        assert!(md.contains("## user\n\nWhat is on my plate?"));
        assert!(md.contains("## assistant\n\nTwo tasks due today."));

        let approvals = fs::read_to_string(out.path().join("approvals.csv")).unwrap();
        assert!(
            approvals
                .contains("prop-1,approved,2026-11-29T12:00:00Z,\"Update inbox, clean\",prop-1.md")
        );

        let outbox_csv = fs::read_to_string(out.path().join("outbox.csv")).unwrap();
        assert!(outbox_csv.contains("Pay water bill"));
    }
}
