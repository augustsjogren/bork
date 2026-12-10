//! User hooks: shell commands from the `[hooks]` config section, run when a
//! card on the focused board changes. Every 2s the TUI compares each card
//! with its last snapshot (like mission notes do) and queues one run per
//! change that has a command. A card seen for the first time only records
//! its snapshot, so starting the TUI or focusing a project runs nothing, and
//! changes made while bork was closed or the project was out of focus are
//! not replayed.
//!
//! Runs go to one background thread that runs them one after another, so a
//! burst of changes never starts many shells at once.

use std::collections::{HashMap, HashSet};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::app::{App, Project};
use crate::attention::Attention;
use crate::types::{AgentStatus, Column, Issue, PrState};

/// A hook still running after this long is killed with its process group.
const HOOK_TIMEOUT: Duration = Duration::from_secs(60);

/// What a hook is run for. The config key is `hooks.<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HookEvent {
    /// The card got its first PR.
    PrOpened,
    /// The card's PR merged.
    PrMerged,
    /// Checks on the user's own open PR started failing.
    ChecksFailed,
    /// A reviewer requested changes on the user's own open PR.
    ChangesRequested,
    /// The card has a new reason to need the user (see `Attention`). Each
    /// reason runs once until the card changes column.
    NeedsYou,
    /// The card changed column, by any means.
    CardMoved,
    /// The card's agent went idle after a run.
    AgentFinished,
}

impl HookEvent {
    const ALL: [HookEvent; 7] = [
        HookEvent::PrOpened,
        HookEvent::PrMerged,
        HookEvent::ChecksFailed,
        HookEvent::ChangesRequested,
        HookEvent::NeedsYou,
        HookEvent::CardMoved,
        HookEvent::AgentFinished,
    ];

    pub fn name(self) -> &'static str {
        match self {
            HookEvent::PrOpened => "pr_opened",
            HookEvent::PrMerged => "pr_merged",
            HookEvent::ChecksFailed => "checks_failed",
            HookEvent::ChangesRequested => "changes_requested",
            HookEvent::NeedsYou => "needs_you",
            HookEvent::CardMoved => "card_moved",
            HookEvent::AgentFinished => "agent_finished",
        }
    }

    pub fn parse(name: &str) -> Option<HookEvent> {
        HookEvent::ALL
            .into_iter()
            .find(|event| event.name() == name)
    }
}

#[derive(Debug, Default)]
pub struct HookSnapshots {
    cards: HashMap<String, CardSnapshot>,
}

#[derive(Debug)]
struct CardSnapshot {
    column: Column,
    pr_number: Option<u32>,
    merged: bool,
    checks_failing: bool,
    changes_requested: bool,
    /// Needs-you reasons already run since the card last changed column, so
    /// one flapping between two states runs once.
    reported: Vec<Attention>,
    /// Start of the agent's current run, in unix seconds.
    busy_since: Option<u64>,
}

/// One hook to run: the command, where, and the `BORK_*` variables it gets.
#[derive(Debug)]
pub struct HookRun {
    pub event: HookEvent,
    pub issue_id: String,
    pub command: String,
    pub cwd: PathBuf,
    pub env: Vec<(&'static str, String)>,
    pub project_root: PathBuf,
}

/// A change found on one card, before it is matched to a command.
struct Change {
    event: HookEvent,
    extra: Option<(&'static str, String)>,
}

impl Change {
    fn plain(event: HookEvent) -> Change {
        Change { event, extra: None }
    }
}

impl Project {
    /// Compare every card with its last snapshot and return a run per change
    /// that has a configured hook. Nothing is tracked while no hook is set.
    pub fn collect_hook_runs(&mut self, now: u64) -> Vec<HookRun> {
        if !self
            .config
            .hooks
            .values()
            .any(|command| !command.is_empty())
        {
            self.hook_snapshots.cards.clear();
            return Vec::new();
        }
        if !self.live.pr_poll_done {
            return Vec::new();
        }

        let mut seen = HashSet::new();
        let mut runs = Vec::new();
        for issue in &self.issues {
            seen.insert(issue.id.clone());
            let pr = self.pr_for(issue);
            let pr_attention = self.pr_attention(issue);
            let attention = self.attention_for(issue).filter(|a| a.needs_you());
            let status = self.resolved_agent_status(issue);
            let current = CardSnapshot {
                column: issue.column,
                pr_number: pr.map(|pr| pr.number),
                merged: pr.is_some_and(|pr| pr.state == PrState::Merged),
                checks_failing: matches!(
                    pr_attention,
                    Some(Attention::ChecksFailing | Attention::ChecksAndChanges)
                ),
                changes_requested: matches!(
                    pr_attention,
                    Some(Attention::ChangesRequested | Attention::ChecksAndChanges)
                ),
                reported: attention.into_iter().collect(),
                busy_since: (status == AgentStatus::Busy).then_some(now),
            };
            let Some(snapshot) = self.hook_snapshots.cards.get_mut(&issue.id) else {
                self.hook_snapshots.cards.insert(issue.id.clone(), current);
                continue;
            };

            let changes = card_changes(snapshot, current, attention, status, now);
            for change in changes {
                let Some(command) = self.config.hooks.get(&change.event) else {
                    continue;
                };
                if command.is_empty() {
                    continue;
                }
                runs.push(self.hook_run(issue, change, command));
            }
        }
        self.hook_snapshots.cards.retain(|id, _| seen.contains(id));
        runs
    }

    fn hook_run(&self, issue: &Issue, change: Change, command: &str) -> HookRun {
        let root = &self.config.project_root;
        let worktree = issue.worktree_path_in(root).filter(|path| path.is_dir());
        let pr = self.pr_for(issue);
        let mut env = vec![
            ("BORK_EVENT", change.event.name().to_string()),
            ("BORK_ISSUE_ID", issue.id.clone()),
            ("BORK_ISSUE_TITLE", issue.title.clone()),
            ("BORK_PROJECT", self.config.project_name.clone()),
            ("BORK_PROJECT_ROOT", root.to_string_lossy().into_owned()),
            (
                "BORK_AGENT_SESSION",
                issue.session_name(&self.config.project_name),
            ),
            ("BORK_COLUMN", issue.column.to_string()),
        ];
        let optional = [
            (
                "BORK_WORKTREE",
                worktree
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
            ),
            ("BORK_BRANCH", self.branch_for(issue).map(str::to_string)),
            ("BORK_PR_NUMBER", pr.map(|pr| pr.number.to_string())),
            ("BORK_PR_URL", pr.map(|pr| pr.url.clone())),
        ];
        env.extend(
            optional
                .into_iter()
                .filter_map(|(key, value)| Some((key, value?))),
        );
        env.extend(change.extra);
        HookRun {
            event: change.event,
            issue_id: issue.id.clone(),
            command: command.to_string(),
            cwd: worktree.unwrap_or_else(|| root.clone()),
            env,
            project_root: root.clone(),
        }
    }
}

/// What changed on one card since `snapshot`, which is updated to match.
/// Order matters: a column change clears the needs-you reasons already run,
/// so a reason arriving with the move still runs.
fn card_changes(
    snapshot: &mut CardSnapshot,
    current: CardSnapshot,
    attention: Option<Attention>,
    status: AgentStatus,
    now: u64,
) -> Vec<Change> {
    let mut changes = Vec::new();
    if current.column != snapshot.column {
        changes.push(Change {
            event: HookEvent::CardMoved,
            extra: Some(("BORK_FROM_COLUMN", snapshot.column.to_string())),
        });
        snapshot.column = current.column;
        snapshot.reported.clear();
    }
    if snapshot.pr_number.is_none() && current.pr_number.is_some() {
        changes.push(Change::plain(HookEvent::PrOpened));
    }
    snapshot.pr_number = current.pr_number.or(snapshot.pr_number);
    if current.merged && !snapshot.merged {
        changes.push(Change::plain(HookEvent::PrMerged));
    }
    snapshot.merged = current.merged;
    if current.checks_failing && !snapshot.checks_failing {
        changes.push(Change::plain(HookEvent::ChecksFailed));
    }
    snapshot.checks_failing = current.checks_failing;
    if current.changes_requested && !snapshot.changes_requested {
        changes.push(Change::plain(HookEvent::ChangesRequested));
    }
    snapshot.changes_requested = current.changes_requested;
    if let Some(attention) = attention.filter(|a| !snapshot.reported.contains(a)) {
        changes.push(Change {
            event: HookEvent::NeedsYou,
            extra: Some((
                "BORK_REASON",
                crate::mission_notes::attention_note(attention).to_string(),
            )),
        });
        snapshot.reported.push(attention);
    }
    if let Some(secs) = crate::mission_notes::finished_run(&mut snapshot.busy_since, status, now) {
        changes.push(Change {
            event: HookEvent::AgentFinished,
            extra: Some(("BORK_RUN_SECS", secs.to_string())),
        });
    }
    changes
}

/// The thread that runs hooks one after another, and what quitting needs to
/// stop it.
pub struct HookRunner {
    tx: mpsc::Sender<HookRun>,
    /// Process group of the hook running now, 0 when none.
    running: Arc<AtomicI32>,
    stopped: Arc<AtomicBool>,
}

impl HookRunner {
    pub fn spawn() -> HookRunner {
        let (tx, rx) = mpsc::channel::<HookRun>();
        let running = Arc::new(AtomicI32::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let (thread_running, thread_stopped) = (running.clone(), stopped.clone());
        thread::spawn(move || {
            for run in rx {
                if thread_stopped.load(Ordering::SeqCst) {
                    return;
                }
                let result = run_hook(&run, HOOK_TIMEOUT, &thread_running);
                // A hook killed by `stop` is not a failure.
                if thread_stopped.load(Ordering::SeqCst) {
                    return;
                }
                if let Err(failure) = result {
                    crate::config::append_error_log(&run.project_root, &[failure]);
                }
            }
        });
        HookRunner {
            tx,
            running,
            stopped,
        }
    }

    pub fn queue(&self, run: HookRun) {
        let _ = self.tx.send(run);
    }

    /// Drop the queued hooks and kill the running one with its process
    /// group, so no hook outlives bork.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let group = self.running.swap(0, Ordering::SeqCst);
        if group > 0 {
            // SAFETY: plain syscall on the hook's own group. `run_hook`
            // clears it right after the reap; only a pid reused within those
            // few instructions could be hit.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

/// The focused project's due hook runs. Other projects drop their
/// snapshots, so focusing one later starts from first sight.
pub fn due_runs(app: &mut App, now: u64) -> Vec<HookRun> {
    let focused = app.focused_project.clone();
    let mut runs = Vec::new();
    for project in &mut app.projects {
        if project.id() == focused {
            runs.extend(project.collect_hook_runs(now));
        } else {
            project.hook_snapshots.cards.clear();
        }
    }
    runs
}

/// Run one hook through `sh -c`, killing its process group after `timeout`.
/// `running` holds the group while it runs, for `HookRunner::stop`. Output is
/// discarded; a failure comes back as an error log line.
fn run_hook(run: &HookRun, timeout: Duration, running: &AtomicI32) -> Result<(), String> {
    let name = run.event.name();
    let issue_id = &run.issue_id;
    let mut child = Command::new("sh")
        .args(["-c", &run.command])
        .current_dir(&run.cwd)
        .envs(run.env.iter().map(|(key, value)| (*key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("hook {name} for {issue_id} did not start: {e}"))?;
    let group = child.id() as i32;
    running.store(group, Ordering::SeqCst);

    let started = Instant::now();
    loop {
        let waited = child.try_wait();
        if !matches!(waited, Ok(None)) {
            // Reaped (or lost): its pid may be reused, so `stop` must not
            // signal it any more.
            running.store(0, Ordering::SeqCst);
        }
        match waited {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "hook {name} for {issue_id} exited {}",
                    status.code().unwrap_or(-1)
                ))
            }
            Ok(None) if started.elapsed() >= timeout => {
                // The hook leads its own process group (`process_group(0)`),
                // so this also stops anything it started.
                unsafe { libc::kill(-group, libc::SIGKILL) };
                running.store(0, Ordering::SeqCst);
                let _ = child.wait();
                return Err(format!(
                    "hook {name} for {issue_id} killed after {}s",
                    timeout.as_secs()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("hook {name} for {issue_id} not awaited: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_parses_back_from_its_name() {
        for event in HookEvent::ALL {
            assert_eq!(HookEvent::parse(event.name()), Some(event));
        }
        assert_eq!(HookEvent::parse("pr_closed"), None);
    }

    fn test_run(dir: &std::path::Path, command: &str) -> HookRun {
        HookRun {
            event: HookEvent::PrMerged,
            issue_id: "bork-7".to_string(),
            command: command.to_string(),
            cwd: dir.to_path_buf(),
            env: vec![("BORK_ISSUE_ID", "bork-7".to_string())],
            project_root: dir.to_path_buf(),
        }
    }

    #[test]
    fn a_hook_runs_in_its_cwd_with_its_variables() {
        let dir = tempfile::tempdir().unwrap();
        let run = test_run(
            dir.path(),
            r#"printf '%s %s' "$BORK_ISSUE_ID" "$(pwd -P)" > out"#,
        );

        run_hook(&run, HOOK_TIMEOUT, &AtomicI32::new(0)).unwrap();

        let out = std::fs::read_to_string(dir.path().join("out")).unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        assert_eq!(out, format!("bork-7 {}", cwd.display()));
    }

    #[test]
    fn a_failing_hook_reports_its_exit_code() {
        let dir = tempfile::tempdir().unwrap();

        let err = run_hook(
            &test_run(dir.path(), "exit 3"),
            HOOK_TIMEOUT,
            &AtomicI32::new(0),
        )
        .unwrap_err();

        assert_eq!(err, "hook pr_merged for bork-7 exited 3");
    }

    #[test]
    fn a_hook_past_its_timeout_is_killed() {
        let dir = tempfile::tempdir().unwrap();

        let err = run_hook(
            &test_run(dir.path(), "sleep 30"),
            Duration::from_millis(200),
            &AtomicI32::new(0),
        )
        .unwrap_err();

        assert!(
            err.starts_with("hook pr_merged for bork-7 killed after"),
            "{err}"
        );
    }

    #[test]
    fn stop_kills_the_running_hook_with_what_it_started_and_drops_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let runner = HookRunner::spawn();
        runner.queue(test_run(dir.path(), "sleep 30 & echo $! > child; wait"));
        runner.queue(test_run(dir.path(), "touch second"));
        let child_file = dir.path().join("child");
        let deadline = Instant::now() + Duration::from_secs(5);
        let child: i32 = loop {
            let pid = std::fs::read_to_string(&child_file).unwrap_or_default();
            if let Ok(pid) = pid.trim().parse() {
                break pid;
            }
            assert!(Instant::now() < deadline, "hook never started");
            thread::sleep(Duration::from_millis(20));
        };

        runner.stop();

        let alive = |pid: i32| unsafe { libc::kill(pid, 0) } == 0;
        while alive(child) {
            assert!(Instant::now() < deadline, "hook's child outlived stop");
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(300));
        assert!(!dir.path().join("second").exists());
    }
}
