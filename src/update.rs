use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};

use crate::external::tmux::BORK_TUI_SESSION;
use crate::global_config;

pub const CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60; // 6 hours

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct UpdateCache {
    last_check: u64,
    update_available: bool,
}

/// Outcome of a single GitHub query. `Failed` means we couldn't determine the
/// answer (no embedded commit, no `gh`, network error, etc.) and the cache
/// must be left alone so we retry next time instead of suppressing the banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResult {
    UpToDate,
    UpdateAvailable,
    Failed,
}

fn cache_path() -> PathBuf {
    global_config::global_config_dir().join("update_check.json")
}

fn load_cache() -> UpdateCache {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &UpdateCache) {
    let path = cache_path();
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
    let _ = std::fs::write(&path, serde_json::to_string(cache).unwrap_or_default());
}

/// Modification time of the cache file as a unix timestamp (seconds).
/// Returns 0 if the file doesn't exist yet. Cheap stat call; safe to poll often.
pub fn cache_mtime_secs() -> u64 {
    std::fs::metadata(cache_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// True if the most recent successful check found an update.
pub fn cached_update_available() -> bool {
    load_cache().update_available
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn non_empty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn resolve_source_repo() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("failed to determine executable path")?;
    let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);

    let mut dir = resolved.parent();
    while let Some(d) = dir {
        if d.join("Cargo.toml").exists() {
            return Ok(d.to_path_buf());
        }
        dir = d.parent();
    }

    bail!(
        "Could not find source repository. \
         bork update requires a source install (symlink from cargo build)."
    )
}

/// The branch checked out in the source repo, or `None` for a detached HEAD or
/// a git failure.
fn checked_out_branch(repo: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["symbolic-ref", "--short", "--quiet", "HEAD"])
        .current_dir(repo)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    non_empty(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Refuse to update a source repo that is not on `main`.
///
/// The update pulls `origin/main` into whatever is checked out and rebuilds. On
/// a branch carrying local work that is a merge of upstream into it — silently,
/// mid-update, in a repo the user was not looking at.
fn ensure_updatable_branch(branch: Option<&str>) -> anyhow::Result<()> {
    match branch {
        Some("main") => Ok(()),
        Some(other) => bail!(
            "Source repo is on '{other}', not main. `bork update` pulls origin/main \
             into the checked-out branch, which would merge upstream into your work. \
             Update it yourself: git fetch && git rebase origin/main && cargo build --release."
        ),
        None => bail!(
            "Source repo has no branch checked out (detached HEAD). \
             Check out main before running `bork update`."
        ),
    }
}

/// The git commit this binary was built from. Prefers the value embedded by
/// `build.rs`; if that's empty (build.rs couldn't reach git), falls back to
/// `git rev-parse HEAD` in the resolved source repo. Memoized for the session.
fn current_commit() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            if let Some(embedded) = non_empty(env!("BORK_GIT_COMMIT").trim().to_string()) {
                return Some(embedded);
            }

            let repo = resolve_source_repo().ok()?;
            let output = crate::external::git_command()
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            non_empty(String::from_utf8_lossy(&output.stdout).trim().to_string())
        })
        .clone()
}

fn github_repo() -> Option<&'static str> {
    let repo = env!("BORK_GITHUB_REPO").trim();
    (!repo.is_empty()).then_some(repo)
}

/// Query GitHub for the current `main` HEAD sha.
fn fetch_remote_head_sha(repo: &str) -> Option<String> {
    let output = crate::external::gh_command()
        .args(["api", &format!("repos/{repo}/commits/main"), "--jq", ".sha"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }
    non_empty(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Returns how many commits `main` on GitHub is ahead of `local_sha`.
/// Returns `None` on any error (gh not available, network issue, sha unknown to GitHub).
fn fetch_commits_behind(repo: &str, local_sha: &str) -> Option<u32> {
    let output = crate::external::gh_command()
        .args([
            "api",
            &format!("repos/{repo}/compare/{local_sha}...main"),
            "--jq",
            ".ahead_by",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Compare the running binary's commit against `origin/main` on GitHub.
/// Returns the verdict plus the local sha and (for display) the remote sha.
/// `Failed` on any error so callers can preserve the previous cache.
///
/// Uses a directional compare (`compare/{local}...main`) instead of simple SHA
/// equality so that dev builds that are ahead of or diverged from main do not
/// produce false-positive `UpdateAvailable` results.
pub fn run_check() -> (CheckResult, Option<String>, Option<String>) {
    let local = current_commit();

    let result = match &local {
        None => CheckResult::Failed,
        Some(sha) => match github_repo().and_then(|repo| fetch_commits_behind(repo, sha)) {
            Some(0) => CheckResult::UpToDate,
            Some(_) => CheckResult::UpdateAvailable,
            None => CheckResult::Failed,
        },
    };

    // Remote SHA is not needed for the check itself; run_check_command fetches
    // it separately for display purposes.
    (result, local, None)
}

/// Periodic check used by the background worker. Honours the cache TTL and
/// only writes the cache on success - failed checks leave the previous result
/// intact and don't bump `last_check`, so we retry on the next interval.
pub fn check_for_update() -> bool {
    let cache = load_cache();
    let now = unix_now();

    if now.saturating_sub(cache.last_check) < CHECK_INTERVAL_SECS {
        return cache.update_available;
    }

    let (result, _, _) = run_check();
    let available = match result {
        CheckResult::UpdateAvailable => true,
        CheckResult::UpToDate => false,
        CheckResult::Failed => return cache.update_available,
    };

    save_cache(&UpdateCache {
        last_check: now,
        update_available: available,
    });
    available
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// `bork update --check` entry point. Bypasses the cache, prints both shas,
/// and writes the result back so a running TUI picks it up via the cache mtime
/// poller.
pub fn run_check_command() -> anyhow::Result<()> {
    let (result, local, _) = run_check();

    if matches!(result, CheckResult::UpToDate | CheckResult::UpdateAvailable) {
        save_cache(&UpdateCache {
            last_check: unix_now(),
            update_available: matches!(result, CheckResult::UpdateAvailable),
        });
    }

    // Fetch the remote SHA separately for display (run_check uses the compare
    // API which doesn't return the remote sha directly).
    let remote = github_repo().and_then(fetch_remote_head_sha);

    let local_str = local.as_deref().map(short_sha).unwrap_or("unknown");
    let remote_str = remote.as_deref().map(short_sha).unwrap_or("unknown");
    let repo = github_repo().unwrap_or("(unknown repo)");

    println!("Repo:           {repo}");
    println!("Current build:  {local_str}");
    println!("Latest on main: {remote_str}");
    println!();

    match result {
        CheckResult::UpToDate => {
            println!("Up to date.");
            Ok(())
        }
        CheckResult::UpdateAvailable => {
            println!("Update available. Run `bork update` to upgrade.");
            Ok(())
        }
        CheckResult::Failed => bail!(
            "Could not determine update status. Ensure `gh` is installed and authenticated, \
             and that this binary was built from a git checkout."
        ),
    }
}

/// Path to the single-instance PID file written by `lock::acquire_lock`.
fn pid_file_path() -> PathBuf {
    global_config::global_config_dir().join("bork.pid")
}

/// Returns true if a process with this PID currently exists.
fn process_alive(pid: i32) -> bool {
    // kill(pid, 0) is the standard way to check existence without sending a signal.
    // Returns 0 on success (process exists, we can signal it), -1 with errno=ESRCH
    // when the process is gone.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Kill the bork TUI process recorded in `~/.config/bork/bork.pid` (if any) and
/// tear down the `bork-tui` tmux wrapper session, so the next `bork` launch
/// starts fresh on the rebuilt binary.
///
/// Best-effort: any failure here is logged but doesn't abort the update.
fn stop_running_instance() {
    let pid_path = pid_file_path();
    let Ok(contents) = std::fs::read_to_string(&pid_path) else {
        return;
    };
    let Ok(pid) = contents.trim().parse::<i32>() else {
        // Corrupt PID file - remove it so the next launch isn't blocked.
        let _ = std::fs::remove_file(&pid_path);
        return;
    };

    // Don't shoot ourselves in the foot.
    if pid as u32 == std::process::id() {
        return;
    }

    if !process_alive(pid) {
        // Stale PID file (process crashed without releasing the lock).
        let _ = std::fs::remove_file(&pid_path);
        let _ = kill_tui_tmux_session();
        return;
    }

    println!("Stopping running bork (PID {pid})...");

    // SIGTERM triggers the handler in lock.rs which sets SIGNAL_RECEIVED; the
    // main loop polls that flag and exits cleanly, dropping the flock and
    // removing the PID file.
    unsafe { libc::kill(pid, libc::SIGTERM) };

    // Wait up to 2s for the process to exit (40 * 50ms).
    for _ in 0..40 {
        if !process_alive(pid) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    if process_alive(pid) {
        // Stuck. Escalate to SIGKILL.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        for _ in 0..20 {
            if !process_alive(pid) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    // Either path may have left the PID file behind (release_lock didn't run
    // on SIGKILL, or the file was recreated). Make sure it's gone.
    let _ = std::fs::remove_file(&pid_path);
    let _ = kill_tui_tmux_session();
}

/// Tear down the tmux wrapper session that hosts the bork TUI. Errors are
/// ignored - if the session is already gone, that's the desired state.
fn kill_tui_tmux_session() -> std::io::Result<()> {
    Command::new("tmux")
        .args(["kill-session", "-t", BORK_TUI_SESSION])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|_| ())
}

/// Count commits on `origin/main` not reachable from `from`. Returns `None` if
/// the rev-list call fails (e.g. unknown SHA), so callers can fall back.
fn count_commits_behind_origin(repo: &PathBuf, from: &str) -> Option<u32> {
    let output = crate::external::git_command()
        .args(["rev-list", &format!("{from}..origin/main"), "--count"])
        .current_dir(repo)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Read `origin/main`'s SHA via local git. `None` if the ref isn't resolvable.
fn local_origin_main_sha(repo: &PathBuf) -> Option<String> {
    let output = crate::external::git_command()
        .args(["rev-parse", "origin/main"])
        .current_dir(repo)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    non_empty(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn run_update() -> anyhow::Result<()> {
    let repo = resolve_source_repo()?;
    ensure_updatable_branch(checked_out_branch(&repo).as_deref())?;
    let current = env!("CARGO_PKG_VERSION");
    let build_sha = current_commit();
    println!("Current version: v{current}");
    println!("Source: {}", repo.display());
    if let Some(sha) = &build_sha {
        println!("Build commit:    {}", short_sha(sha));
    }
    println!();

    stop_running_instance();

    println!("Fetching latest...");
    let fetch = crate::external::git_command()
        .args(["fetch", "origin", "main", "--quiet"])
        .current_dir(&repo)
        .status()
        .context("failed to run git fetch")?;

    if !fetch.success() {
        bail!("git fetch failed");
    }

    // Compare the *installed binary's* build commit against origin/main, not
    // the source worktree's HEAD. HEAD can equal or run ahead of origin/main
    // (squash-merged PRs, local commits, feature-branch worktrees) while the
    // actually-running binary is still stale. Falls back to HEAD if the build
    // SHA isn't available in the local source repo.
    let compare_from = build_sha.as_deref().unwrap_or("HEAD");
    let behind = count_commits_behind_origin(&repo, compare_from)
        .or_else(|| count_commits_behind_origin(&repo, "HEAD"))
        .context("failed to check for updates")?;

    if behind == 0 {
        if let Some(sha) = local_origin_main_sha(&repo) {
            println!("origin/main:     {}", short_sha(&sha));
        }
        println!("Already up to date (v{current}).");
        return Ok(());
    }

    println!("{behind} new commit(s) available.");
    println!();

    integrate_origin_main(&repo)?;

    println!();
    println!("Building...");
    println!();

    let build = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(&repo)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("failed to run cargo build")?;

    if !build.success() {
        bail!("cargo build failed");
    }

    // Mark the cache as checked now with no update pending. Using unix_now()
    // as last_check prevents the background worker in a running TUI session
    // from immediately re-checking (and re-showing the banner) just because
    // last_check was reset to 0. The worker will re-check after CHECK_INTERVAL_SECS,
    // by which point the user should have restarted bork with the new binary.
    save_cache(&UpdateCache {
        last_check: unix_now(),
        update_available: false,
    });

    println!();
    println!("Updated to latest. Restart bork to use the new version.");

    Ok(())
}

/// Bring the checked-out `main` up to `origin/main`.
///
/// A stock checkout fast-forwards. A fork carrying its own commits on `main`
/// is rebased onto `origin/main`, keeping the tip author as committer and
/// leaving a backup branch at the old tip. A rebase that conflicts is aborted,
/// so the checkout is left exactly as it was.
fn integrate_origin_main(repo: &Path) -> anyhow::Result<()> {
    let dirty = git_stdout(repo, &["status", "--porcelain"])?;
    if !dirty.is_empty() {
        bail!(
            "Source repo has uncommitted changes. Commit or stash them, then rerun `bork update`."
        );
    }

    let ahead: u32 = git_stdout(repo, &["rev-list", "--count", "origin/main..HEAD"])?
        .parse()
        .context("failed to count local commits")?;

    if ahead == 0 {
        println!("Fast-forwarding to origin/main...");
        return run_git(repo, &["merge", "--ff-only", "--quiet", "origin/main"]);
    }

    let backup = format!("main-backup-update-{}", unix_now());
    run_git(repo, &["branch", "-f", &backup, "HEAD"])?;
    println!("Rebasing {ahead} local commit(s) onto origin/main (old tip saved as {backup})...");

    let name = git_stdout(repo, &["log", "-1", "--format=%an"])?;
    let email = git_stdout(repo, &["log", "-1", "--format=%ae"])?;
    let rebase = crate::external::git_command()
        .args(["rebase", "--quiet", "origin/main"])
        .env("GIT_COMMITTER_NAME", &name)
        .env("GIT_COMMITTER_EMAIL", &email)
        .current_dir(repo)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("failed to run git rebase")?;

    if rebase.success() {
        return Ok(());
    }

    let _ = run_git(repo, &["rebase", "--abort"]);
    bail!(
        "Rebasing your local commits onto origin/main hit a conflict, so it was aborted \
         and main is unchanged. An upstream squash-merge of one of your commits is the \
         usual cause: drop that commit in `git rebase -i origin/main`, then run \
         `cargo build --release`."
    )
}

fn git_stdout(repo: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = crate::external::git_command()
        .args(args)
        .current_dir(repo)
        .stderr(Stdio::null())
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!("git {} failed", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_git(repo: &Path, args: &[&str]) -> anyhow::Result<()> {
    git_stdout(repo, args).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=Fork", "-c", "user.email=fork@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn commit_file(dir: &Path, file: &str, contents: &str, message: &str) {
        std::fs::write(dir.join(file), contents).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    fn repo_with_upstream_ahead() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        commit_file(repo, "base.txt", "base", "base");
        git(repo, &["branch", "upstream"]);
        git(repo, &["checkout", "-q", "upstream"]);
        commit_file(repo, "upstream.txt", "upstream", "upstream change");
        git(
            repo,
            &["update-ref", "refs/remotes/origin/main", "upstream"],
        );
        git(repo, &["checkout", "-q", "main"]);
        dir
    }

    #[test]
    fn update_fast_forwards_a_stock_checkout() {
        let dir = repo_with_upstream_ahead();
        let repo = dir.path();

        integrate_origin_main(repo).unwrap();

        assert_eq!(
            git(repo, &["rev-parse", "HEAD"]),
            git(repo, &["rev-parse", "origin/main"])
        );
    }

    #[test]
    fn update_rebases_fork_commits_onto_upstream_keeping_their_committer() {
        let dir = repo_with_upstream_ahead();
        let repo = dir.path();
        commit_file(repo, "fork.txt", "fork", "fork feature");

        integrate_origin_main(repo).unwrap();

        assert_eq!(
            git(repo, &["rev-parse", "HEAD~1"]),
            git(repo, &["rev-parse", "origin/main"])
        );
        assert_eq!(
            git(repo, &["log", "-1", "--format=%s|%ce"]),
            "fork feature|fork@example.com"
        );
        assert!(git(repo, &["branch", "--list", "main-backup-update-*"])
            .contains("main-backup-update-"));
    }

    #[test]
    fn update_aborts_a_conflicting_rebase_and_leaves_main_untouched() {
        let dir = repo_with_upstream_ahead();
        let repo = dir.path();
        commit_file(
            repo,
            "upstream.txt",
            "fork's version",
            "fork edits the same file",
        );
        let before = git(repo, &["rev-parse", "HEAD"]);

        let err = integrate_origin_main(repo).expect_err("conflicting rebase must fail");

        assert!(err.to_string().contains("aborted"), "got: {err}");
        assert_eq!(git(repo, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn update_refuses_a_dirty_checkout() {
        let dir = repo_with_upstream_ahead();
        let repo = dir.path();
        std::fs::write(repo.join("base.txt"), "edited").unwrap();

        let err = integrate_origin_main(repo).expect_err("dirty tree must not be rebased");

        assert!(
            err.to_string().contains("uncommitted changes"),
            "got: {err}"
        );
    }

    #[test]
    fn update_is_allowed_on_main() {
        assert!(ensure_updatable_branch(Some("main")).is_ok());
    }

    #[test]
    fn update_is_refused_on_a_fork_branch() {
        // The update pulls origin/main into whatever is checked out, so on a
        // branch carrying local work it would merge upstream into that work.
        let err = ensure_updatable_branch(Some("feature-branch"))
            .expect_err("a non-main branch must not be pulled into");

        assert!(err.to_string().contains("feature-branch"), "got: {err}");
        assert!(
            err.to_string().contains("git rebase origin/main"),
            "got: {err}"
        );
    }

    #[test]
    fn update_is_refused_on_a_detached_head() {
        let err = ensure_updatable_branch(None).expect_err("detached HEAD is not updatable");

        assert!(err.to_string().contains("detached HEAD"), "got: {err}");
    }
}
