//! Which integration branch a change is measured against.
//!
//! `main` is the released branch. `develop` is the integration branch that agent pull requests
//! land on. A branch cut from `develop` does not contain `main`'s later commits, so measuring it
//! against `main` scores every function that `develop` already carries as if this change had
//! introduced it. The gates therefore measure a change against the branch it descends from.
//!
//! The rule is the fork, not the tip. `origin/develop` stays the base when the merge-base of
//! `HEAD` and `origin/develop` is not already contained in `origin/main`. A later commit on
//! `develop` does not drop a feature branch back to `main`. The scored revision is that
//! merge-base, so the diff is the feature commits. Once `develop` has been merged into `main`,
//! `main` is the tighter base, and a branch cut from `main` never picks `develop` up by accident.

use std::path::Path;

use liberado_common::process::std_command;

/// The released branch.
pub const MAIN: &str = "origin/main";
/// The integration branch agent work lands on.
pub const DEVELOP: &str = "origin/develop";

/// The revision a diff gate compares `HEAD` with when the caller names none.
///
/// Returns `HEAD^1` when `HEAD` is the base itself, so a push to an integration branch still
/// scores the commit it just added instead of an empty diff.
pub fn default_base_rev(root: &Path, head: &str) -> Result<String, Box<dyn std::error::Error>> {
    let candidate = if descends_from_develop(root) {
        DEVELOP
    } else {
        MAIN
    };
    if merge_of(root, "HEAD", candidate)? == head {
        return Ok("HEAD^1".into());
    }
    Ok(candidate.to_string())
}

/// The merge base of `HEAD` and [`default_base_rev`], for callers that diff a revision.
///
/// Fails when no remote base ref exists; an isolated repository falls back to `HEAD^` at the
/// call site.
pub fn change_base(root: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let head = rev(root, "HEAD")?;
    let base = default_base_rev(root, &head)?;
    merge_of(root, "HEAD", &base)
}

/// True when the merge-base of `HEAD` and `origin/develop` is a develop commit that
/// `origin/main` does not already contain.
///
/// The tip of `origin/develop` may have moved past the fork. Requiring that tip to be an
/// ancestor of `HEAD` would fall back to `main` and score every develop commit as this change.
fn descends_from_develop(root: &Path) -> bool {
    if rev(root, DEVELOP).is_err() {
        return false;
    }
    let Ok(fork) = merge_of(root, "HEAD", DEVELOP) else {
        return false;
    };
    match rev(root, MAIN) {
        Ok(_) => !is_ancestor(root, &fork, MAIN),
        Err(_) => true,
    }
}

fn is_ancestor(root: &Path, ancestor: &str, descendant: &str) -> bool {
    std_command("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(root)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn rev(root: &Path, spec: &str) -> Result<String, Box<dyn std::error::Error>> {
    git_text(root, &["rev-parse", spec])
}

fn merge_of(root: &Path, left: &str, right: &str) -> Result<String, Box<dyn std::error::Error>> {
    git_text(root, &["merge-base", left, right])
}

fn git_text(root: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = std_command("git").args(args).current_dir(root).output()?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::{DEVELOP, MAIN, change_base, default_base_rev};
    use std::path::Path;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    fn git_out(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        git(dir.path(), &["config", "user.name", "Test"]);
        git(dir.path(), &["config", "core.autocrlf", "false"]);
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        dir
    }

    fn commit(dir: &Path, body: &str, message: &str) {
        std::fs::write(dir.join("work.txt"), body).unwrap();
        git(dir, &["add", "--", "work.txt"]);
        git(dir, &["commit", "-m", message]);
    }

    fn commit_file(dir: &Path, name: &str, body: &str, message: &str) {
        std::fs::write(dir.join(name), body).unwrap();
        git(dir, &["add", "--", name]);
        git(dir, &["commit", "-m", message]);
    }

    /// `main` and `develop` share a root, then each takes one commit of its own.
    fn diverged_repo() -> tempfile::TempDir {
        let dir = init_repo();
        commit(dir.path(), "root", "root");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(dir.path(), &["checkout", "-b", "develop"]);
        commit(dir.path(), "develop work", "develop");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        git(dir.path(), &["checkout", "main"]);
        commit(dir.path(), "main work", "main");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        dir
    }

    #[test]
    fn a_branch_off_develop_is_measured_against_develop() {
        let dir = diverged_repo();
        git(dir.path(), &["checkout", "-b", "feat/x", "develop"]);
        commit(dir.path(), "feature work", "feature");
        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), DEVELOP);
        assert_eq!(
            change_base(dir.path()).unwrap(),
            git_out(dir.path(), &["rev-parse", "origin/develop"])
        );
    }

    #[test]
    fn a_branch_off_main_is_measured_against_main() {
        let dir = diverged_repo();
        git(dir.path(), &["checkout", "-b", "feat/y", "main"]);
        commit(dir.path(), "feature work", "feature");
        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), MAIN);
    }

    #[test]
    fn develop_contained_in_main_falls_back_to_main() {
        let dir = init_repo();
        commit(dir.path(), "root", "root");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        git(dir.path(), &["checkout", "-b", "feat/z"]);
        commit(dir.path(), "feature work", "feature");
        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), MAIN);
    }

    #[test]
    fn a_missing_develop_ref_keeps_main() {
        let dir = init_repo();
        commit(dir.path(), "root", "root");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(dir.path(), &["checkout", "-b", "feat/w"]);
        commit(dir.path(), "feature work", "feature");
        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), MAIN);
    }

    #[test]
    fn head_at_the_base_falls_back_to_its_parent() {
        let dir = diverged_repo();
        git(dir.path(), &["checkout", "develop"]);
        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), "HEAD^1");
    }

    /// A feature branch keeps `origin/develop` after that tip moves. The scored diff is the
    /// feature file only. Requiring the tip to be an ancestor of `HEAD` fails this test.
    #[test]
    fn a_moved_develop_tip_keeps_develop_and_scores_only_the_feature_file() {
        let dir = init_repo();
        commit_file(dir.path(), "root.txt", "root", "root");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(dir.path(), &["checkout", "-b", "develop"]);
        commit_file(dir.path(), "develop-only.txt", "develop", "develop");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        git(dir.path(), &["checkout", "main"]);
        commit_file(dir.path(), "main-only.txt", "main", "main");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(dir.path(), &["checkout", "-b", "feat/x", "develop"]);
        commit_file(dir.path(), "feature-only.txt", "feature", "feature");
        git(dir.path(), &["checkout", "develop"]);
        commit_file(dir.path(), "later-develop.txt", "later", "later develop");
        git(
            dir.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        git(dir.path(), &["checkout", "feat/x"]);

        let head = git_out(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(default_base_rev(dir.path(), &head).unwrap(), DEVELOP);
        let scored = change_base(dir.path()).unwrap();
        assert_eq!(
            scored,
            git_out(dir.path(), &["merge-base", "HEAD", DEVELOP])
        );
        let diff = git_out(dir.path(), &["diff", "--name-only", &scored, "HEAD"]);
        assert_eq!(diff, "feature-only.txt");
    }
}
