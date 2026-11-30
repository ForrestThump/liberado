//! `liberado doctor` — end-to-end health, config, credential, disk, outbox, and daemon probe.
//!
//! Exits non-zero when any required check fails (for example, a revoked Telegram bot token,
//! invalid config, unreadable vault, corrupt outbox, low free disk, or a `503` readiness probe
//! from a targeted daemon).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use liberado_common::UtcStamp;
use liberado_outbox::{DB_FILE, Outbox};
use liberado_server::{ReadinessCheck, ReadinessReport, check_disk_space, check_telegram_channels};
use serde::Serialize;

const DAEMON_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct DoctorArgs {
    json: bool,
    server: Option<String>,
    vault: Option<PathBuf>,
    data_dir: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    ok: bool,
    config_dir: String,
    data_dir: String,
    checks: Vec<ReadinessCheck>,
}

pub async fn run(
    args: &mut impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let opts = parse_args(args)?;
    let report = collect_report(&opts).await;
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human(&report);
    }
    if report.ok {
        Ok(())
    } else {
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|c| c.required && !c.ok)
            .map(|c| c.name.as_str())
            .collect();
        Err(format!("doctor failed: {}", failed.join(", ")).into())
    }
}

fn parse_args(args: &mut impl Iterator<Item = String>) -> Result<DoctorArgs, String> {
    let mut opts = DoctorArgs::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => opts.json = true,
            "--server" => opts.server = Some(next_value(args, "--server")?),
            "--vault" => opts.vault = Some(PathBuf::from(next_value(args, "--vault")?)),
            "--data-dir" => opts.data_dir = Some(PathBuf::from(next_value(args, "--data-dir")?)),
            other => {
                return Err(format!(
                    "unknown argument '{other}'\nusage: liberado doctor [--json] [--server <url>] [--vault <path>] [--data-dir <path>]"
                ));
            }
        }
    }
    Ok(opts)
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("{flag} requires a value"))
}

async fn collect_report(opts: &DoctorArgs) -> DoctorReport {
    let config_dir = liberado_config::config_dir();
    let data_dir = opts
        .data_dir
        .clone()
        .unwrap_or_else(liberado_config::data_dir);

    let (config_check, config_vault) = check_config(config_dir.as_deref());
    let vault_path = opts
        .vault
        .clone()
        .or_else(|| std::env::var("LIBERADO_VAULT").ok().map(PathBuf::from))
        .or(config_vault);
    let vault_check = check_vault(vault_path.as_deref());
    let (disk_check, _) = check_disk_space(&data_dir);
    let outbox_check = check_outbox(&data_dir);
    let telegram_check = check_telegram_channels().await;

    let mut checks = vec![
        config_check,
        vault_check,
        disk_check,
        outbox_check,
        telegram_check,
    ];

    let server_url = opts
        .server
        .clone()
        .or_else(|| std::env::var("LIBERADO_SERVER").ok())
        .filter(|u| !u.trim().is_empty());
    if let Some(url) = server_url {
        checks.push(check_live_daemon(&url).await);
    }

    let ok = checks.iter().all(|c| c.ok || !c.required);
    DoctorReport {
        ok,
        config_dir: config_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<none>".to_string()),
        data_dir: data_dir.display().to_string(),
        checks,
    }
}

fn check_config(config_dir: Option<&Path>) -> (ReadinessCheck, Option<PathBuf>) {
    let dir_label = config_dir
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<none>".to_string());
    let present: Vec<&str> = config_dir
        .map(|dir| {
            ["topology.toml", "policy.toml", "tuning.toml"]
                .iter()
                .filter(|name| dir.join(name).is_file())
                .copied()
                .collect()
        })
        .unwrap_or_default();
    match liberado_config::load_config(config_dir) {
        Ok((cfg, _)) => {
            let vault = if cfg.topology.vault_path.as_os_str().is_empty() {
                None
            } else {
                Some(cfg.topology.vault_path)
            };
            let detail = if present.is_empty() {
                format!("{dir_label} (defaults only)")
            } else {
                format!("{dir_label} ({})", present.join(", "))
            };
            (ok_check("config", true, "ok", Some(detail)), vault)
        }
        Err(err) => (
            fail_check("config", true, &format!("{dir_label} — {err}")),
            None,
        ),
    }
}

fn check_vault(vault_path: Option<&Path>) -> ReadinessCheck {
    let Some(path) = vault_path else {
        return fail_check(
            "vault",
            true,
            "no vault path configured (set topology.vault_path or LIBERADO_VAULT)",
        );
    };
    if !path.is_dir() {
        return fail_check(
            "vault",
            true,
            &format!("vault directory does not exist: {}", path.display()),
        );
    }
    match std::fs::read_dir(path) {
        Ok(_) => ok_check("vault", true, "ok", Some(path.display().to_string())),
        Err(err) => fail_check("vault", true, &format!("vault unreadable: {err}")),
    }
}

fn check_outbox(data_dir: &Path) -> ReadinessCheck {
    let db_path = data_dir.join(DB_FILE);
    if !db_path.is_file() {
        return ReadinessCheck {
            name: "outbox".into(),
            ok: true,
            required: false,
            status: "skipped".into(),
            detail: Some(format!("{} not created yet", db_path.display())),
        };
    }
    let outbox = match Outbox::open(&db_path) {
        Ok(store) => store,
        Err(err) => return fail_check("outbox", true, &format!("failed to open outbox: {err}")),
    };
    match outbox.counts(UtcStamp::now()) {
        Ok(counts) if counts.dead > 0 => fail_check(
            "outbox",
            true,
            &format!("{} dead outbox items require attention", counts.dead),
        ),
        Ok(counts) => ok_check(
            "outbox",
            true,
            "ok",
            Some(format!(
                "pending={} failed={} dead=0",
                counts.pending, counts.failed
            )),
        ),
        Err(err) => fail_check("outbox", true, &format!("outbox query failed: {err}")),
    }
}

async fn check_live_daemon(server_url: &str) -> ReadinessCheck {
    let url = format!("{}/api/health/ready", server_url.trim_end_matches('/'));
    let client = match reqwest::Client::builder().timeout(DAEMON_TIMEOUT).build() {
        Ok(c) => c,
        Err(err) => return fail_check("daemon", true, &format!("http client error: {err}")),
    };
    let response = match client.get(&url).send().await {
        Ok(resp) => resp,
        Err(err) => return fail_check("daemon", true, &format!("unreachable at {url}: {err}")),
    };
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status.is_success() {
        return ok_check("daemon", true, "ready", Some(url));
    }
    let detail = summarize_readiness_failure(&body, status.as_u16());
    fail_check("daemon", true, &detail)
}

fn summarize_readiness_failure(body: &str, status: u16) -> String {
    if let Ok(report) = serde_json::from_str::<ReadinessReport>(body) {
        let bad: Vec<String> = report
            .checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| match &c.detail {
                Some(d) => format!("{} ({d})", c.name),
                None => c.name.clone(),
            })
            .collect();
        if !bad.is_empty() {
            return format!("HTTP {status}: {}", bad.join("; "));
        }
    }
    format!("HTTP {status}")
}

fn print_human(report: &DoctorReport) {
    print!("{}", format_human(report));
}

fn format_human(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Config dir: {}", report.config_dir);
    let _ = writeln!(out, "Data dir:   {}", report.data_dir);
    for check in &report.checks {
        let badge = check_badge(check);
        match &check.detail {
            Some(detail) => {
                let _ = writeln!(out, "[{badge}] {:<14} {detail}", check.name);
            }
            None => {
                let _ = writeln!(out, "[{badge}] {}", check.name);
            }
        }
    }
    let summary = if report.ok { "READY" } else { "UNHEALTHY" };
    let _ = writeln!(out, "Result: {summary}");
    out
}

fn check_badge(check: &ReadinessCheck) -> &'static str {
    if !check.ok {
        "FAIL"
    } else if check.status == "skipped" {
        "SKIP"
    } else {
        " OK "
    }
}

fn ok_check(name: &str, required: bool, status: &str, detail: Option<String>) -> ReadinessCheck {
    ReadinessCheck {
        name: name.to_string(),
        ok: true,
        required,
        status: status.to_string(),
        detail,
    }
}

fn fail_check(name: &str, required: bool, detail: &str) -> ReadinessCheck {
    ReadinessCheck {
        name: name.to_string(),
        ok: false,
        required,
        status: "error".to_string(),
        detail: Some(detail.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_supports_json_server_vault_and_data_dir() {
        let mut iter = [
            "--json",
            "--server",
            "http://127.0.0.1:4201",
            "--vault",
            "/tmp/v",
            "--data-dir",
            "/tmp/d",
        ]
        .into_iter()
        .map(String::from);
        let opts = parse_args(&mut iter).unwrap();
        assert!(opts.json);
        assert_eq!(opts.server.as_deref(), Some("http://127.0.0.1:4201"));
        assert_eq!(opts.vault.as_deref(), Some(Path::new("/tmp/v")));
        assert_eq!(opts.data_dir.as_deref(), Some(Path::new("/tmp/d")));
    }

    #[test]
    fn summarize_readiness_failure_names_failing_checks() {
        let body = serde_json::json!({
            "ready": false,
            "checks": [
                { "name": "vault_watcher", "ok": true, "required": true, "status": "active" },
                { "name": "telegram", "ok": false, "required": true, "status": "error", "detail": "main: telegram getMe 401" }
            ],
            "outbox": { "pending": 0, "failed": 0, "dead": 0 }
        })
        .to_string();
        let summary = summarize_readiness_failure(&body, 503);
        assert!(summary.contains("503"));
        assert!(summary.contains("telegram"));
        assert!(summary.contains("401"));
    }

    #[test]
    fn format_human_renders_ok_skip_fail_and_result_lines() {
        let report = DoctorReport {
            ok: false,
            config_dir: "/etc/liberado".into(),
            data_dir: "/var/lib/liberado".into(),
            checks: vec![
                ok_check("config", true, "ok", Some("loaded".into())),
                ReadinessCheck {
                    name: "outbox".into(),
                    ok: true,
                    required: false,
                    status: "skipped".into(),
                    detail: None,
                },
                fail_check("telegram", true, "401"),
            ],
        };
        let text = format_human(&report);
        assert!(text.contains("[ OK ] config"));
        assert!(text.contains("[SKIP] outbox"));
        assert!(text.contains("[FAIL] telegram"));
        assert!(text.contains("Result: UNHEALTHY"));

        let ok_report = DoctorReport { ok: true, ..report };
        assert!(format_human(&ok_report).contains("Result: READY"));
    }
}
