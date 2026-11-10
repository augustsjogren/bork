//! CLI-side issue operations. Each function loads state, applies a mutation,
//! and saves inline — the CLI is a short-lived process with no in-memory
//! board, so it must persist before it exits.
//!
//! The shared, testable mutation *logic* lives on the domain types (e.g.
//! [`Issue::move_to_column`] owns the `done_at` invariant, [`Issue::build`]
//! owns the create invariants). The TUI (`handler`/`app`) calls those same
//! methods but defers persistence: it mutates the in-memory board and
//! `mark_dirty()`s, and the main loop flushes (via `flush_project_state`,
//! which merges any external CLI write first). Persistence timing therefore
//! stays deliberately per-caller — inline here, dirty-flush in the TUI —
//! while the mutation invariants are single-sourced on the domain types.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::agent_config;
use crate::config;
use crate::external::agent;
use crate::types::{
    AgentKind, AgentMode, Column, DeletedIssue, Issue, IssueDraft, IssueKind, CLOUD_KIND_LOCKED,
};
use crate::ui::styles::truncate;
use crate::worktree;

pub fn next_issue_id(issues: &[Issue], deleted: &[DeletedIssue], project_name: &str) -> String {
    next_issue_id_after(issues, deleted, project_name, 0)
}

/// Next free `{project}-{n}` ID, skipping `offset` extra slots. The offset
/// supports batch-creating issues before any of them is pushed to the list.
/// Deleted issues still hold their IDs, so restoring one never clashes.
pub fn next_issue_id_after(
    issues: &[Issue],
    deleted: &[DeletedIssue],
    project_name: &str,
    offset: u32,
) -> String {
    let prefix = format!("{}-", project_name);
    let max_num = issues
        .iter()
        .chain(deleted.iter().map(|entry| &entry.issue))
        .filter_map(|issue| {
            issue
                .id
                .strip_prefix(&prefix)
                .and_then(|s| s.parse::<u32>().ok())
        })
        .max()
        .unwrap_or(0);

    format!("{}{}", prefix, max_num + 1 + offset)
}

fn find_issue_index(issues: &[Issue], id: &str) -> Option<usize> {
    let lower = id.to_lowercase();
    issues.iter().position(|i| i.id.to_lowercase() == lower)
}

/// Position of the deleted entry for `id`, or an error naming it. With
/// `deleted_at`, only that exact entry matches.
fn find_deleted_index(
    deleted: &[DeletedIssue],
    id: &str,
    deleted_at: Option<u64>,
) -> anyhow::Result<usize> {
    deleted
        .iter()
        .position(|entry| {
            entry.issue.id.eq_ignore_ascii_case(id)
                && deleted_at.is_none_or(|at| entry.deleted_at == at)
        })
        .ok_or_else(|| anyhow::anyhow!("No deleted issue '{}'", id))
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct ListOptions {
    pub column: Option<Column>,
    pub json: bool,
    /// When set, restrict output to the connected component of links that
    /// contains this issue id (the anchor plus everything reachable via links).
    pub linked: Option<String>,
    /// When set, restrict output to the members of this mission.
    pub mission: Option<String>,
}

/// Connected component of the link graph containing `anchor` (BFS over
/// `linked_issues`). Returns lowercased ids, including the anchor itself.
pub fn linked_component(issues: &[Issue], anchor: &str) -> HashSet<String> {
    let by_id: HashMap<String, &Issue> = issues.iter().map(|i| (i.id.to_lowercase(), i)).collect();
    let mut seen = HashSet::new();
    let mut queue = vec![anchor.to_lowercase()];
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(issue) = by_id.get(&id) {
            for linked in &issue.linked_issues {
                let next = linked.to_lowercase();
                if !seen.contains(&next) {
                    queue.push(next);
                }
            }
        }
    }
    seen
}

pub fn list_issues(project_root: &Path, opts: &ListOptions) -> anyhow::Result<String> {
    let state = config::load_state(project_root);
    let config = config::load_config_from(project_root);

    let component = opts
        .linked
        .as_deref()
        .map(|anchor| linked_component(&state.issues, anchor));
    if let Some(mission_id) = opts.mission.as_deref() {
        require_mission(&state.issues, mission_id)?;
    }

    let issues: Vec<&Issue> = state
        .issues
        .iter()
        .filter(|i| opts.column.is_none() || Some(i.column) == opts.column)
        .filter(|i| {
            component
                .as_ref()
                .is_none_or(|c| c.contains(&i.id.to_lowercase()))
        })
        .filter(|i| {
            opts.mission
                .as_deref()
                .is_none_or(|mission_id| in_mission(&state.issues, i, mission_id))
        })
        .collect();

    if opts.json {
        return Ok(serde_json::to_string_pretty(&issues)?);
    }

    if issues.is_empty() {
        return Ok("No issues found.".to_string());
    }

    format_issue_table(&issues, &config.project_name)
}

/// Deleted issues that can still be restored, newest first.
pub fn list_deleted(project_root: &Path, json: bool) -> anyhow::Result<String> {
    let state = config::load_state(project_root);
    let mut entries: Vec<&DeletedIssue> = state.deleted_issues.iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.deleted_at));

    if json {
        return Ok(serde_json::to_string_pretty(&entries)?);
    }
    if entries.is_empty() {
        return Ok("No deleted issues.".to_string());
    }

    let now = now_epoch();
    let headers = ["ID", "TITLE", "KIND", "DELETED", "LINKS"];
    let rows: Vec<[String; 5]> = entries
        .iter()
        .map(|entry| {
            [
                entry.issue.id.clone(),
                truncate(&entry.issue.title, 40),
                entry.issue.kind.to_string(),
                format!("{} ago", format_age(now.saturating_sub(entry.deleted_at))),
                entry.issue.linked_issues.join(", "),
            ]
        })
        .collect();
    Ok(format_table(&headers, &rows))
}

pub fn format_age(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn format_table<const N: usize>(headers: &[&str; N], rows: &[[String; N]]) -> String {
    let widths: [usize; N] = std::array::from_fn(|col| {
        let max_row_w = rows.iter().map(|r| r[col].chars().count()).max();
        headers[col].len().max(max_row_w.unwrap_or(0))
    });
    let mut out = String::new();
    for row in std::iter::once(&headers.map(str::to_string)).chain(rows) {
        let line: Vec<String> = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{:<width$}", cell, width = width))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn format_issue_table(issues: &[&Issue], _project_name: &str) -> anyhow::Result<String> {
    let headers = ["ID", "TITLE", "COLUMN", "AGENT", "MODE", "WORKTREE"];

    let rows: Vec<[String; 6]> = issues
        .iter()
        .map(|i| {
            [
                i.id.clone(),
                truncate(&i.title, 40),
                i.column.to_string(),
                i.agent_kind.to_string(),
                i.agent_mode.to_string(),
                i.worktree.clone().unwrap_or_default(),
            ]
        })
        .collect();

    Ok(format_table(&headers, &rows))
}

#[derive(Default)]
pub struct CreateOptions {
    pub title: String,
    pub column: Option<Column>,
    pub agent_kind: Option<AgentKind>,
    pub agent_mode: Option<AgentMode>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub kind: Option<IssueKind>,
}

/// Reject a `--model` value the agent can't take: blank, flag-like, or an
/// agent with no model flag.
fn validate_model(model: &str, agent_kind: AgentKind) -> anyhow::Result<()> {
    if model.trim().is_empty() {
        anyhow::bail!("--model can't be empty");
    }
    if model.starts_with('-') {
        anyhow::bail!("--model value '{}' looks like a flag", model);
    }
    if !agent::supports_model(agent_kind) {
        anyhow::bail!(
            "{} doesn't support --model; set the model in its own config or use another agent",
            agent_kind
        );
    }
    Ok(())
}

/// Mode for a new issue when none is chosen: the configured `default_mode`,
/// else yolo for agents that support it and build for the rest.
pub fn default_agent_mode(config: &config::AppConfig, agent_kind: AgentKind) -> AgentMode {
    if let Some(mode) = config.agent_mode {
        return mode;
    }
    if agent::supports_yolo(agent_kind) {
        AgentMode::Yolo
    } else {
        AgentMode::Build
    }
}

pub fn create_issue(project_root: &Path, opts: CreateOptions) -> anyhow::Result<Issue> {
    config::with_state_lock(project_root, || create_issue_locked(project_root, opts))
}

fn create_issue_locked(project_root: &Path, opts: CreateOptions) -> anyhow::Result<Issue> {
    let config = config::load_config_from(project_root);
    let mut state = config::load_state(project_root);

    let id = next_issue_id(&state.issues, &state.deleted_issues, &config.project_name);
    let column = opts.column.unwrap_or(Column::Todo);
    let kind = opts.kind.unwrap_or(IssueKind::Agentic);
    let agent_kind = opts
        .agent_kind
        .unwrap_or_else(|| agent_config::default_agent_for(&config));
    let agent_mode = opts
        .agent_mode
        .unwrap_or_else(|| default_agent_mode(&config, agent_kind));
    if let Some(model) = opts.model.as_deref() {
        validate_model(model, agent_kind)?;
    }

    let issue = Issue::build(
        IssueDraft {
            id,
            title: opts.title,
            column,
            agent_kind,
            kind,
            agent_mode,
            model: opts.model,
            prompt: opts.prompt,
        },
        now_epoch(),
    );

    state.issues.push(issue.clone());
    config::save_state(&state, project_root)?;

    Ok(issue)
}

#[derive(Default)]
pub struct UpdateOptions {
    pub title: Option<String>,
    pub column: Option<Column>,
    pub agent_kind: Option<AgentKind>,
    pub agent_mode: Option<AgentMode>,
    /// `Some("")` clears the override back to the agent's default, mirroring
    /// how an empty `prompt` clears the prompt below.
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub kind: Option<IssueKind>,
    /// Existing session id to attach under the issue's (new) agent.
    pub session: Option<String>,
}

/// Attach `session_id` to `issue`'s current agent so its next launch resumes
/// it. `exists` is the agent's `has_session` check, injected for tests.
/// Returns whether the live tmux session must be killed first.
fn attach_session(
    issue: &mut Issue,
    session_id: String,
    exists: impl Fn(AgentKind, &str) -> bool,
) -> anyhow::Result<bool> {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        anyhow::bail!(
            "{}: session id is empty; use `bork issue reset-session {}` to forget a session",
            issue.id,
            issue.id
        );
    }
    if !issue.kind.is_agentic() {
        anyhow::bail!(
            "{} is a {} issue; only agentic issues have agent sessions",
            issue.id,
            issue.kind
        );
    }
    let agent = issue.agent_kind;
    if !exists(agent, &session_id) {
        anyhow::bail!("{agent} has no session '{session_id}'");
    }
    Ok(issue.attach_session(session_id))
}

pub fn update_issue(
    project_root: &Path,
    issue_id: &str,
    opts: UpdateOptions,
) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    if let Some(kind) = opts.kind {
        if !issue.kind_change_allowed(kind) {
            anyhow::bail!("{}: {}", issue.id, CLOUD_KIND_LOCKED);
        }
    }

    if let Some(title) = opts.title {
        issue.title = title;
    }
    if let Some(column) = opts.column {
        issue.move_to_column(column, now_epoch());
    }
    let mut session_stale = false;
    if let Some(agent_kind) = opts.agent_kind {
        session_stale |= issue.set_agent_kind(agent_kind);
    }
    if let Some(agent_mode) = opts.agent_mode {
        issue.agent_mode = agent_mode;
    }
    // After the agent change, which clears the model, so `--agent X --model Y`
    // validates Y against X and keeps it.
    if let Some(model) = opts.model {
        if model.is_empty() {
            issue.model = None;
        } else {
            validate_model(&model, issue.agent_kind)?;
            issue.model = Some(model);
        }
    }
    if let Some(prompt) = opts.prompt {
        if prompt.is_empty() {
            issue.prompt = None;
        } else {
            issue.prompt = Some(prompt);
        }
    }
    if let Some(kind) = opts.kind {
        session_stale |= issue.set_kind(kind);
    }
    // After the agent and kind changes, so `--agent X --session S` attaches to
    // X, and a kind change that clears the sessions doesn't drop S.
    if let Some(session_id) = opts.session {
        session_stale |= attach_session(issue, session_id, |agent, sid| {
            agent::provider(agent).has_session(project_root, sid)
        })?;
    }

    if session_stale {
        // Kill any live session so it isn't re-attached with the old kind's
        // prompt and cwd, the old agent's process, or a conversation other
        // than the attached session. A failed cleanup aborts here, before the
        // state is persisted below, so it cannot leave an untracked old agent
        // running against saved changes.
        let config = config::load_config_from(project_root);
        agent::terminate_session(project_root, &issue.session_name(&config.project_name))?;
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

/// Store a launch's result for `bork issue launch` run by hand, when no TUI
/// or `bork issue start` is waiting to do it. A lost session with no new id
/// to replace it is dropped, so the next launch doesn't retry the dead one.
pub fn record_launch(
    project_root: &Path,
    launched: &Issue,
    session_id: Option<String>,
    session_dir: Option<String>,
    setup_ran: bool,
    replaced_lost_session: bool,
) -> anyhow::Result<()> {
    let mut state = config::load_state(project_root);
    let idx = find_issue_index(&state.issues, &launched.id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", launched.id))?;
    let issue = &mut state.issues[idx];
    // Only drop the id this launch found dead, not one a later launch stored.
    let forget_lost = replaced_lost_session
        && session_id.is_none()
        && issue.accepts_launch_result(launched.kind, launched.agent_kind)
        && issue.current_session_id() == launched.current_session_id();
    issue.record_launch(
        launched.kind,
        launched.agent_kind,
        session_id,
        session_dir,
        setup_ran,
    );
    if forget_lost {
        issue.forget_session(launched.agent_kind);
    }
    config::save_state(&state, project_root)
}

/// Store `bork issue start`'s launch result: move a Todo card to In Progress
/// and record the session. Returns the saved state.
pub fn record_start(
    project_root: &Path,
    launched: &Issue,
    session_id: Option<String>,
    session_dir: Option<String>,
    setup_ran: bool,
) -> anyhow::Result<config::AppState> {
    config::with_state_lock(project_root, || {
        let mut state = config::load_state(project_root);
        if let Some(saved) = state.issues.iter_mut().find(|i| i.id == launched.id) {
            if saved.column == Column::Todo {
                saved.column = Column::InProgress;
            }
            saved.record_launch(
                launched.kind,
                launched.agent_kind,
                session_id,
                session_dir,
                setup_ran,
            );
        }
        config::save_state(&state, project_root)?;
        Ok(state)
    })
}

pub struct SessionReset {
    pub issue_id: String,
    pub agent: AgentKind,
    pub removed: bool,
}

/// Forget the stored session for `agent` (default: the issue's agent) so the
/// next launch starts fresh. Kills the live session when it runs that agent,
/// since re-attaching it would keep the old conversation going.
pub fn reset_session(
    project_root: &Path,
    issue_id: &str,
    agent: Option<AgentKind>,
) -> anyhow::Result<SessionReset> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];
    let agent = agent.unwrap_or(issue.agent_kind);
    let removed = issue.sessions.contains_key(&agent);

    if removed {
        // Kill first so a failed cleanup aborts before the state is saved.
        if issue.forgetting_kills_session(agent) {
            let config = config::load_config_from(project_root);
            agent::terminate_session(project_root, &issue.session_name(&config.project_name))?;
        }
        issue.forget_session(agent);
        config::save_state(&state, project_root)?;
    }

    Ok(SessionReset {
        issue_id: state.issues[idx].id.clone(),
        agent,
        removed,
    })
}

pub fn delete_issue(project_root: &Path, issue_id: &str) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let config = config::load_config_from(project_root);
    let session_name = state.issues[idx].session_name(&config.project_name);
    agent::terminate_session(project_root, &session_name)?;

    let removed = soft_delete(
        &mut state.issues,
        &mut state.deleted_issues,
        idx,
        now_epoch(),
    );
    config::save_state(&state, project_root)?;
    Ok(removed.issue)
}

/// Move `issues[idx]` to the deleted list and strip its id from the other
/// issues' links. The deleted entry keeps the issue's own `linked_issues`, so
/// [`restore_deleted`] can put both sides back. Members keep a deleted
/// mission's id, which [`mission_of`] ignores until a restore brings the
/// mission back; purging clears it. Its saved plans stay until the entry is
/// purged.
pub fn soft_delete(
    issues: &mut Vec<Issue>,
    deleted: &mut Vec<DeletedIssue>,
    idx: usize,
    now: u64,
) -> DeletedIssue {
    let issue = issues.remove(idx);
    for other in issues.iter_mut() {
        other
            .linked_issues
            .retain(|l| !l.eq_ignore_ascii_case(&issue.id));
    }
    deleted.retain(|entry| !entry.issue.id.eq_ignore_ascii_case(&issue.id));
    let entry = DeletedIssue {
        issue,
        deleted_at: now,
    };
    deleted.push(entry.clone());
    entry
}

/// Put a deleted issue back on the board with its original id and fields.
/// With `deleted_at`, only that exact entry is restored (undo uses this, so it
/// never brings back a later delete of the same id). Links are re-added on the
/// issues that still exist; links to issues that are gone are dropped.
pub fn restore_deleted(
    issues: &mut Vec<Issue>,
    deleted: &mut Vec<DeletedIssue>,
    issue_id: &str,
    deleted_at: Option<u64>,
) -> anyhow::Result<Issue> {
    let pos = find_deleted_index(deleted, issue_id, deleted_at)?;
    if find_issue_index(issues, issue_id).is_some() {
        anyhow::bail!(
            "Can't restore {}: an issue with that id is already on the board",
            deleted[pos].issue.id
        );
    }
    let mut issue = deleted.remove(pos).issue;
    restore_links(issues, deleted, &mut issue);
    issues.push(issue.clone());
    Ok(issue)
}

/// Re-add `restored`'s id to every issue it links to, keeping links symmetric.
/// A link to an issue that is still deleted is handed to that issue's entry,
/// so restoring it later reconnects both sides whatever the restore order.
/// Links to issues that are gone for good are dropped.
fn restore_links(issues: &mut [Issue], deleted: &mut [DeletedIssue], restored: &mut Issue) {
    restored.linked_issues.retain(|linked_id| {
        if let Some(idx) = find_issue_index(issues, linked_id) {
            let other = &mut issues[idx];
            if !other.is_linked_to(&restored.id) {
                other.linked_issues.push(restored.id.clone());
            }
            return true;
        }
        if let Ok(idx) = find_deleted_index(deleted, linked_id, None) {
            let other = &mut deleted[idx].issue;
            if !other.is_linked_to(&restored.id) {
                other.linked_issues.push(restored.id.clone());
            }
        }
        false
    });
}

/// Deleted entries older than `keep_days`, removed from `deleted`.
pub fn take_expired(
    deleted: &mut Vec<DeletedIssue>,
    now: u64,
    keep_days: u64,
) -> Vec<DeletedIssue> {
    let max_age = keep_days.saturating_mul(86_400);
    let (expired, kept) = std::mem::take(deleted)
        .into_iter()
        .partition(|entry| now.saturating_sub(entry.deleted_at) >= max_age);
    *deleted = kept;
    expired
}

pub fn restore_issue(project_root: &Path, issue_id: &str) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);
    let issue = restore_deleted(&mut state.issues, &mut state.deleted_issues, issue_id, None)?;
    config::save_state(&state, project_root)?;
    Ok(issue)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeTarget<'a> {
    One(&'a str),
    All,
    /// Entries older than the `keep_deleted_days` config.
    Expired,
}

/// Permanently remove deleted issues and their saved plans, and release the
/// members of a purged mission. Returns the purged entries.
pub fn purge_deleted(
    project_root: &Path,
    target: PurgeTarget<'_>,
) -> anyhow::Result<Vec<DeletedIssue>> {
    let mut state = config::load_state(project_root);
    let purged = match target {
        PurgeTarget::One(issue_id) => {
            let pos = find_deleted_index(&state.deleted_issues, issue_id, None)?;
            vec![state.deleted_issues.remove(pos)]
        }
        PurgeTarget::All => std::mem::take(&mut state.deleted_issues),
        PurgeTarget::Expired => {
            let keep_days = config::load_config_from(project_root).keep_deleted_days;
            take_expired(&mut state.deleted_issues, now_epoch(), keep_days)
        }
    };
    if purged.is_empty() {
        return Ok(purged);
    }
    for entry in &purged {
        if find_issue_index(&state.issues, &entry.issue.id).is_none() {
            remove_link_references(&mut state.issues, &entry.issue.id);
        }
    }
    config::save_state(&state, project_root)?;
    remove_purged_plans(project_root, &state.issues, &purged)?;
    Ok(purged)
}

/// Remove the saved plans of purged issues. Skips an id that is back on the
/// board (restored by another writer), since the plan is its own again.
pub fn remove_purged_plans(
    project_root: &Path,
    issues: &[Issue],
    purged: &[DeletedIssue],
) -> anyhow::Result<()> {
    let mut failed = Vec::new();
    for entry in purged {
        let id = &entry.issue.id;
        if find_issue_index(issues, id).is_some() {
            continue;
        }
        if let Err(e) = crate::issue_plan::remove_saved_plans(project_root, id, entry.issue.kind) {
            failed.push(format!("{id}: {e:#}"));
        }
    }
    if !failed.is_empty() {
        anyhow::bail!("Couldn't remove saved plans ({})", failed.join("; "));
    }
    Ok(())
}

/// Drop `removed_id` from every issue's `linked_issues` and `mission_id`,
/// keeping links symmetric after an issue is deleted or archived.
pub fn remove_link_references(issues: &mut [Issue], removed_id: &str) {
    for issue in issues.iter_mut() {
        issue
            .linked_issues
            .retain(|l| !l.eq_ignore_ascii_case(removed_id));
        if issue
            .mission_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(removed_id))
        {
            issue.mission_id = None;
        }
    }
}

/// Tie two issues together. Links are symmetric: each issue records the other's
/// id. Both issues must exist in the same project; self-links are rejected.
pub fn link_issues(project_root: &Path, a: &str, b: &str) -> anyhow::Result<(String, String)> {
    config::with_state_lock(project_root, || link_issues_locked(project_root, a, b))
}

fn link_issues_locked(project_root: &Path, a: &str, b: &str) -> anyhow::Result<(String, String)> {
    let mut state = config::load_state(project_root);

    let idx_a = find_issue_index(&state.issues, a)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", a))?;
    let idx_b = find_issue_index(&state.issues, b)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", b))?;

    if idx_a == idx_b {
        anyhow::bail!("Cannot link an issue to itself");
    }

    let id_a = state.issues[idx_a].id.clone();
    let id_b = state.issues[idx_b].id.clone();

    if !state.issues[idx_a].is_linked_to(&id_b) {
        state.issues[idx_a].linked_issues.push(id_b.clone());
    }
    if !state.issues[idx_b].is_linked_to(&id_a) {
        state.issues[idx_b].linked_issues.push(id_a.clone());
    }

    config::save_state(&state, project_root)?;
    Ok((id_a, id_b))
}

/// Remove a symmetric link between two issues.
pub fn unlink_issues(project_root: &Path, a: &str, b: &str) -> anyhow::Result<(String, String)> {
    let mut state = config::load_state(project_root);

    let idx_a = find_issue_index(&state.issues, a)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", a))?;
    let idx_b = find_issue_index(&state.issues, b)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", b))?;

    let id_a = state.issues[idx_a].id.clone();
    let id_b = state.issues[idx_b].id.clone();

    state.issues[idx_a]
        .linked_issues
        .retain(|l| !l.eq_ignore_ascii_case(&id_b));
    state.issues[idx_b]
        .linked_issues
        .retain(|l| !l.eq_ignore_ascii_case(&id_a));

    config::save_state(&state, project_root)?;
    Ok((id_a, id_b))
}

/// The mission `issue` belongs to, when its `mission_id` still names a
/// Mission and `issue` isn't a coordinator itself. Ids are kept across kind
/// changes, so turning either side back restores the membership.
pub fn mission_of<'a>(issues: &'a [Issue], issue: &Issue) -> Option<&'a Issue> {
    if issue.kind.is_coordinator() {
        return None;
    }
    find_mission(issues, issue.mission_id.as_deref()?)
}

pub fn is_mission(issues: &[Issue], issue_id: &str) -> bool {
    find_mission(issues, issue_id).is_some()
}

fn find_mission<'a>(issues: &'a [Issue], mission_id: &str) -> Option<&'a Issue> {
    let idx = find_issue_index(issues, mission_id)?;
    Some(&issues[idx]).filter(|mission| mission.kind == IssueKind::Mission)
}

fn require_mission<'a>(issues: &'a [Issue], mission_id: &str) -> anyhow::Result<&'a Issue> {
    find_mission(issues, mission_id)
        .ok_or_else(|| anyhow::anyhow!("{} is not a mission", mission_id))
}

fn in_mission(issues: &[Issue], issue: &Issue, mission_id: &str) -> bool {
    is_mission(issues, mission_id) && is_member_of(issue, mission_id)
}

/// Whether `issue` names `mission_id` as its mission. Callers must already
/// know `mission_id` is a mission (see `is_mission`); this skips that lookup
/// so per-frame board filters stay linear.
pub fn is_member_of(issue: &Issue, mission_id: &str) -> bool {
    !issue.kind.is_coordinator()
        && issue
            .mission_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(mission_id))
}

fn mission_members<'a>(
    issues: &'a [Issue],
    mission_id: &'a str,
) -> impl Iterator<Item = &'a Issue> {
    issues
        .iter()
        .filter(move |issue| in_mission(issues, issue, mission_id))
}

/// Put `issue_ids` under the mission `mission_id`. Validates every id before
/// changing any, so a bad id leaves the board untouched. Returns the
/// mission's canonical id.
pub fn assign_mission(
    project_root: &Path,
    mission_id: &str,
    issue_ids: &[String],
) -> anyhow::Result<String> {
    let mut state = config::load_state(project_root);
    let mission_id = assign_mission_in(&mut state.issues, mission_id, issue_ids)?;
    config::save_state(&state, project_root)?;
    Ok(mission_id)
}

pub fn assign_mission_in(
    issues: &mut [Issue],
    mission_id: &str,
    issue_ids: &[String],
) -> anyhow::Result<String> {
    let mission_id = require_mission(issues, mission_id)?.id.clone();

    let mut member_indexes = Vec::with_capacity(issue_ids.len());
    for issue_id in issue_ids {
        let idx = find_issue_index(issues, issue_id)
            .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;
        if issues[idx].kind.is_coordinator() {
            anyhow::bail!(
                "{} is itself a {}, so it can't join a mission",
                issues[idx].id,
                issues[idx].kind.to_string().to_lowercase()
            );
        }
        member_indexes.push(idx);
    }

    for idx in member_indexes {
        issues[idx].mission_id = Some(mission_id.clone());
    }
    Ok(mission_id)
}

/// Take those of `issue_ids` that are members of `mission_id` out of it.
/// Returns the ids that changed.
pub fn leave_mission_in(
    issues: &mut [Issue],
    mission_id: &str,
    issue_ids: &[String],
) -> Vec<String> {
    let mut left = Vec::new();
    for issue in issues.iter_mut() {
        if issue_ids.contains(&issue.id) && is_member_of(issue, mission_id) {
            issue.mission_id = None;
            left.push(issue.id.clone());
        }
    }
    left
}

/// Turn the TUI's notes about member cards to this mission's mission control
/// on or off. Returns the mission's id.
pub fn set_mission_notes(
    project_root: &Path,
    mission_id: &str,
    on: bool,
) -> anyhow::Result<String> {
    let mut state = config::load_state(project_root);
    let mission_id = require_mission(&state.issues, mission_id)?.id.clone();
    let idx = find_issue_index(&state.issues, &mission_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", mission_id))?;
    state.issues[idx].mission_notes_off = !on;
    config::save_state(&state, project_root)?;
    Ok(mission_id)
}

pub fn leave_mission(project_root: &Path, issue_id: &str) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);
    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    if mission_of(&state.issues, &state.issues[idx]).is_none() {
        anyhow::bail!("{} is not in a mission", state.issues[idx].id);
    }
    state.issues[idx].mission_id = None;
    let updated = state.issues[idx].clone();
    config::save_state(&state, project_root)?;
    Ok(updated)
}

/// Append a reference (Slack thread, doc, dashboard) to the mission's
/// `links.md`, one Markdown list item per link. Returns the file's path.
pub fn add_mission_link(
    project_root: &Path,
    mission_id: &str,
    url: &str,
    note: Option<&str>,
) -> anyhow::Result<std::path::PathBuf> {
    let state = config::load_state(project_root);
    let mission = require_mission(&state.issues, mission_id)?;

    let url = url.trim();
    if !url.contains("://") {
        anyhow::bail!(
            "'{}' doesn't look like a link; expected `[mission-id] <url>`",
            url
        );
    }
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    if breaks_line(url) || note.is_some_and(breaks_line) {
        anyhow::bail!("link and note must each fit on one line");
    }

    let dir = mission_context_dir(project_root, &mission.id)?;
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(crate::backup::MISSION_LINKS_NAME);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    match note {
        Some(note) => writeln!(file, "- {url} — {note}")?,
        None => writeln!(file, "- {url}")?,
    }
    Ok(path)
}

/// Control characters and Unicode line separators would start a new list
/// item in `links.md`, or read as one to an agent.
fn breaks_line(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

fn mission_context_dir(
    project_root: &Path,
    mission_id: &str,
) -> anyhow::Result<std::path::PathBuf> {
    if !crate::backup::select::is_plain_component(mission_id) {
        anyhow::bail!("invalid mission id {mission_id:?}");
    }
    Ok(crate::backup::issue_plan_dir(project_root, mission_id))
}

/// Append the board's notes about a mission's cards to its `notes.md`, one
/// list item per note stamped with the local time.
pub fn append_mission_notes(
    project_root: &Path,
    mission_id: &str,
    notes: &[String],
) -> anyhow::Result<()> {
    let dir = mission_context_dir(project_root, mission_id)?;
    std::fs::create_dir_all(&dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(crate::backup::MISSION_NOTES_NAME))?;
    let now = local_minute(crate::app::unix_now());
    for note in notes {
        writeln!(file, "- [{now}] {note}")?;
    }
    Ok(())
}

/// Replace a mission's `cards.md` with the board's current list of its cards.
pub fn write_mission_cards(
    project_root: &Path,
    mission_id: &str,
    cards: &str,
) -> anyhow::Result<()> {
    let dir = mission_context_dir(project_root, mission_id)?;
    std::fs::create_dir_all(&dir)?;
    config::atomic_write(
        &dir.join(crate::backup::MISSION_CARDS_NAME),
        cards.as_bytes(),
    )
}

/// A mission's newest `limit` notes, newest first, without the list marker.
/// No notes file yet means no notes.
pub fn recent_mission_notes(
    project_root: &Path,
    mission_id: &str,
    limit: usize,
) -> anyhow::Result<Vec<String>> {
    let path =
        mission_context_dir(project_root, mission_id)?.join(crate::backup::MISSION_NOTES_NAME);
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    Ok(text
        .lines()
        .rev()
        .filter_map(|line| line.strip_prefix("- "))
        .take(limit)
        .map(str::to_string)
        .collect())
}

/// `unix_secs` as `YYYY-MM-DD HH:MM` in the machine's time zone.
fn local_minute(unix_secs: u64) -> String {
    let time = unix_secs as libc::time_t;
    // SAFETY: `tm` is plain data that localtime_r fills; both pointers are valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return unix_secs.to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// Ask a running mission control to write a handoff into its plan, so a
/// fresh session (`restart_mission`) can take over. Returns its session name.
pub fn request_mission_handoff(project_root: &Path, mission_id: &str) -> anyhow::Result<String> {
    let state = config::load_state(project_root);
    let config = config::load_config_from(project_root);
    let mission = require_mission(&state.issues, mission_id)?;
    let session_name = mission.session_name(&config.project_name);
    if !crate::external::tmux::session_exists(&session_name) {
        anyhow::bail!("{} has no running session to hand off", mission.id);
    }

    type_into_agent(project_root, &session_name, &handoff_request(&mission.id))?;
    Ok(session_name)
}

/// Type one line into the agent pane of `session_name`. The text must reach
/// the agent itself: at a shell prompt it would run as a command, and in an
/// approval menu its keys would pick options, so both are refused.
pub fn type_into_agent(project_root: &Path, session_name: &str, text: &str) -> anyhow::Result<()> {
    use crate::external::tmux;

    let pane = tmux::agent_pane(session_name);
    match tmux::pane_current_command(&pane) {
        Some(command) if !tmux::is_shell(&command) => {}
        _ => anyhow::bail!("no agent is running in {session_name}"),
    }
    if agent_waits_for_approval(project_root, session_name) {
        anyhow::bail!("the agent in {session_name} is waiting for an approval; answer it first");
    }

    tmux::type_line(&pane, text)?;
    Ok(())
}

fn agent_waits_for_approval(project_root: &Path, session_name: &str) -> bool {
    let path = config::agent_status_dir(project_root).join(format!("{session_name}.json"));
    std::fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str::<crate::types::AgentStatusInfo>(&contents).ok())
        .is_some_and(|info| {
            matches!(
                info.status,
                crate::types::AgentStatus::WaitingPermission
                    | crate::types::AgentStatus::WaitingApproval
            )
        })
}

/// Typed into the agent's input, so it must stay on one line.
fn handoff_request(mission_id: &str) -> String {
    let plan = format!(
        "{}/{mission_id}/{}",
        crate::backup::PLANS_DIR,
        crate::backup::PLAN_NAME
    );
    format!(
        "Mission control will be restarted with a fresh session that starts from your files, not this conversation. \
Write a section headed Handoff at the end of {plan} now: where the mission stands, decisions and why, what each member issue is waiting on, open questions, and your next steps. \
Save any reference you rely on with `bork mission link`. \
Then reply HANDOFF READY and stop."
    )
}

/// Replace mission control with a fresh session: forget its conversation,
/// then relaunch with `replace_running`, which kills the running session
/// first. The new session rebuilds its state from `plans/<mission-id>/`.
/// Returns the new session's name.
pub fn restart_mission(project_root: &Path, mission_id: &str) -> anyhow::Result<String> {
    let mut state = config::load_state(project_root);
    let config = config::load_config_from(project_root);
    let idx = find_issue_index(&state.issues, mission_id)
        .filter(|&idx| state.issues[idx].kind == IssueKind::Mission)
        .ok_or_else(|| anyhow::anyhow!("{} is not a mission", mission_id))?;

    let mission = &mut state.issues[idx];
    // The restart kills the mission's session, which would take a command
    // run from any of its windows down before the fresh launch.
    let session_name = mission.session_name(&config.project_name);
    if crate::external::tmux::current_session().as_deref() == Some(session_name.as_str()) {
        anyhow::bail!(
            "run `bork mission restart` from outside {}'s own session, e.g. from the board",
            mission.id
        );
    }
    mission.forget_session(mission.agent_kind);
    config::save_state(&state, project_root)?;

    let fresh = &state.issues[idx];
    let options = agent::LaunchOptions {
        replace_running: true,
        ..Default::default()
    };
    let outcome = agent::launch_session_with(fresh, &config, options)
        .map_err(|e| anyhow::anyhow!("Failed to launch agent: {e}"))?;
    record_launch(
        project_root,
        fresh,
        outcome.agent_session_id,
        outcome.session_dir,
        outcome.setup_ran,
        false,
    )?;
    Ok(outcome.session_name)
}

/// Everything a fresh mission-control session needs to pick a mission up:
/// its scope, Linear context, members and saved links.
pub fn show_mission(project_root: &Path, mission_id: &str) -> anyhow::Result<String> {
    let state = config::load_state(project_root);
    let mission = require_mission(&state.issues, mission_id)?;
    let context_dir = mission_context_dir(project_root, &mission.id)?;

    let mut out = String::new();
    let _ = writeln!(out, "Mission:  {} \"{}\"", mission.id, mission.title);
    let _ = writeln!(out, "Column:   {}", mission.column);
    if let Some(prompt) = &mission.prompt {
        let _ = writeln!(out, "Scope:    {}", prompt.replace('\n', "\n          "));
    }
    for project in &mission.linear_projects {
        let _ = writeln!(out, "Linear:   {} - {}", project.name, project.url);
    }
    let _ = writeln!(
        out,
        "Context:  {} ({}, {}, {}, {})",
        context_dir.display(),
        crate::backup::PLAN_NAME,
        crate::backup::MISSION_LINKS_NAME,
        crate::backup::MISSION_NOTES_NAME,
        crate::backup::MISSION_CARDS_NAME
    );

    let members: Vec<&Issue> = state
        .issues
        .iter()
        .filter(|issue| is_member_of(issue, &mission.id))
        .collect();
    let _ = writeln!(out, "\nMembers:");
    if members.is_empty() {
        let _ = writeln!(out, "  none");
    } else {
        out.push_str(&format_issue_table(&members, "")?);
        out.push('\n');
    }

    let _ = writeln!(out, "\nLinks:");
    match std::fs::read_to_string(context_dir.join(crate::backup::MISSION_LINKS_NAME)) {
        Ok(links) if !links.trim().is_empty() => out.push_str(links.trim_end()),
        Ok(_) => out.push_str("  none"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => out.push_str("  none"),
        Err(e) => return Err(e.into()),
    }

    Ok(out)
}

pub fn show_issue(project_root: &Path, issue_id: &str, json: bool) -> anyhow::Result<String> {
    let state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &state.issues[idx];

    if json {
        return Ok(serde_json::to_string_pretty(issue)?);
    }

    let mut out = String::new();
    let _ = writeln!(out, "ID:       {}", issue.id);
    let _ = writeln!(out, "Title:    {}", issue.title);
    let _ = writeln!(out, "Kind:     {}", issue.kind);
    let _ = writeln!(out, "Column:   {}", issue.column);
    let _ = writeln!(out, "Agent:    {}", issue.agent_kind);
    let _ = writeln!(out, "Mode:     {}", issue.agent_mode);
    if let Some(ref model) = issue.model {
        let _ = writeln!(out, "Model:    {}", model);
    }
    if let Some(ref prompt) = issue.prompt {
        let _ = writeln!(out, "Prompt:   {}", prompt);
    }
    if let Some(ref wt) = issue.worktree {
        let _ = writeln!(out, "Worktree: {}", wt);
    }
    if !issue.linear_links.is_empty() {
        let ids: Vec<&str> = issue.linear_identifiers();
        let _ = writeln!(out, "Linear:   {}", ids.join(", "));
    }
    if !issue.linear_projects.is_empty() {
        let names: Vec<&str> = issue
            .linear_projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        let _ = writeln!(out, "Projects: {}", names.join(", "));
    }
    if !issue.github_pr_links.is_empty() {
        let nums: Vec<String> = issue
            .pr_numbers()
            .iter()
            .map(|n| format!("#{}", n))
            .collect();
        let _ = writeln!(out, "PR:       {}", nums.join(", "));
    }
    if let Some(number) = issue.github_stack {
        let _ = writeln!(out, "Stack:    #{number}");
    }
    if !issue.linked_issues.is_empty() {
        let _ = writeln!(out, "Linked:   {}", issue.linked_issues.join(", "));
    }
    if let Some(mission) = mission_of(&state.issues, issue) {
        let _ = writeln!(out, "Mission:  {} \"{}\"", mission.id, mission.title);
    }
    if issue.kind == IssueKind::Mission {
        let member_ids: Vec<&str> = mission_members(&state.issues, &issue.id)
            .map(|member| member.id.as_str())
            .collect();
        if !member_ids.is_empty() {
            let _ = writeln!(out, "Members:  {}", member_ids.join(", "));
        }
    }

    Ok(out.trim_end().to_string())
}

pub fn attach_linear(
    project_root: &Path,
    issue_id: &str,
    link: crate::types::LinkedLinear,
) -> anyhow::Result<Issue> {
    config::with_state_lock(project_root, || {
        attach_linear_locked(project_root, issue_id, link)
    })
}

fn attach_linear_locked(
    project_root: &Path,
    issue_id: &str,
    link: crate::types::LinkedLinear,
) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    let existing = issue
        .linear_links
        .iter_mut()
        .find(|known| known.identifier == link.identifier);
    match existing {
        // Re-attaching fills in a link that was stored without its URL.
        Some(known) if known.url.is_empty() && !link.url.is_empty() => {
            known.id = link.id;
            known.url = link.url;
        }
        Some(_) => {}
        None => issue.linear_links.push(link),
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

/// Attach the Linear ticket each ticketless card names in its title's
/// `[ABC-123]` prefix. An untouched PR import gets the ticket in its import
/// baseline too, so it stays untouched and can still fold into a stack card.
/// Returns `(issue id, ticket)` for every card changed, or that would change
/// with `dry_run`.
pub fn attach_linear_from_titles(
    project_root: &Path,
    dry_run: bool,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut state = config::load_state(project_root);
    let config = config::load_config_from(project_root);

    let mut attached = Vec::new();
    for issue in &mut state.issues {
        if !issue.linear_links.is_empty() {
            continue;
        }
        let Some(identifier) =
            crate::types::linear_identifier_in_title(&issue.title, &config.project_name)
        else {
            continue;
        };
        attached.push((issue.id.clone(), identifier.clone()));
        if dry_run {
            continue;
        }

        let untouched = issue.is_untouched_pr_import();
        issue
            .linear_links
            .push(crate::types::LinkedLinear::from_identifier(
                identifier.clone(),
            ));
        if let Some(baseline) = issue.pr_import_baseline.as_mut().filter(|_| untouched) {
            baseline.linear_identifier = Some(identifier);
        }
    }

    if !dry_run && !attached.is_empty() {
        config::save_state(&state, project_root)?;
    }
    Ok(attached)
}

pub fn attach_pr(project_root: &Path, issue_id: &str, pr_number: u32) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    if issue.kind.is_coordinator() {
        anyhow::bail!(
            "Cannot attach a PR to '{}': orchestrator and mission issues have no PR links",
            issue.id
        );
    }

    if !issue.has_pr_number(pr_number) {
        issue.github_pr_links.push(crate::types::LinkedGithubPr {
            number: pr_number,
            imported: false,
            import_source: None,
        });
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn detach_linear(
    project_root: &Path,
    issue_id: &str,
    linear_identifier: &str,
) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let identifier = linear_identifier.to_uppercase();
    let issue = &mut state.issues[idx];

    let before = issue.linear_links.len();
    issue.linear_links.retain(|l| l.identifier != identifier);
    if issue.linear_links.len() == before {
        anyhow::bail!("Issue '{}' has no Linear link '{}'", issue.id, identifier);
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn attach_linear_project(
    project_root: &Path,
    issue_id: &str,
    project: crate::types::LinkedLinearProject,
) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    if !issue.kind.links_linear_projects() {
        anyhow::bail!(
            "Cannot attach a Linear project to '{}': only orchestrator and mission issues have project links",
            issue.id
        );
    }

    if !issue.linear_projects.iter().any(|p| p.id == project.id) {
        issue.linear_projects.push(project);
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn detach_linear_project(
    project_root: &Path,
    issue_id: &str,
    slug: &str,
) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    let before = issue.linear_projects.len();
    issue.linear_projects.retain(|p| p.slug != slug);
    if issue.linear_projects.len() == before {
        anyhow::bail!("Issue '{}' has no Linear project '{}'", issue.id, slug);
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn detach_pr(project_root: &Path, issue_id: &str, pr_number: u32) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    let issue = &mut state.issues[idx];

    let before = issue.github_pr_links.len();
    issue.github_pr_links.retain(|l| l.number != pr_number);
    if issue.github_pr_links.len() == before {
        anyhow::bail!("Issue '{}' has no PR link #{}", issue.id, pr_number);
    }

    let updated = issue.clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn clear_linear(project_root: &Path, issue_id: &str) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    state.issues[idx].linear_links.clear();

    let updated = state.issues[idx].clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub fn clear_pr(project_root: &Path, issue_id: &str) -> anyhow::Result<Issue> {
    let mut state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;

    state.issues[idx].github_pr_links.clear();

    let updated = state.issues[idx].clone();
    config::save_state(&state, project_root)?;

    Ok(updated)
}

pub struct MoveIssuesReport {
    pub moved: Vec<Issue>,
    pub skipped: Vec<String>,
}

#[cfg(test)]
pub fn move_issue(project_root: &Path, issue_id: &str, column: Column) -> anyhow::Result<Issue> {
    let report = move_issues(project_root, &[issue_id.to_string()], None, column)?;
    report
        .moved
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))
}

pub fn move_issues(
    project_root: &Path,
    issue_ids: &[String],
    linked: Option<&str>,
    column: Column,
) -> anyhow::Result<MoveIssuesReport> {
    let mut state = config::load_state(project_root);
    let mut targets: HashSet<String> = issue_ids.iter().map(|id| id.to_lowercase()).collect();
    let mut skipped = Vec::new();

    if let Some(anchor) = linked {
        if find_issue_index(&state.issues, anchor).is_some() {
            targets.extend(linked_component(&state.issues, anchor));
        } else {
            skipped.push(anchor.to_string());
        }
    }

    let mut moved = Vec::new();
    for id in targets {
        let Some(idx) = find_issue_index(&state.issues, &id) else {
            skipped.push(id);
            continue;
        };
        state.issues[idx].move_to_column(column, now_epoch());
        moved.push(state.issues[idx].clone());
    }

    if !moved.is_empty() {
        config::save_state(&state, project_root)?;
    }

    Ok(MoveIssuesReport { moved, skipped })
}

pub struct ArchiveReport {
    pub issue_id: String,
    pub title: String,
    pub session_name: String,
    pub session_killed: bool,
    pub worktree_removed: Option<String>,
    /// Exit code of a teardown script that failed but `--force` went past.
    pub teardown_failed: Option<i32>,
}

/// Archive an issue: kill its agent session, run the teardown script, remove
/// its worktree, and move it to Done.
///
/// `force` lets the archive proceed past a failing teardown script and
/// discards uncommitted changes in the worktree.
pub fn archive_issue(
    project_root: &Path,
    issue_id: &str,
    force: bool,
) -> anyhow::Result<ArchiveReport> {
    let app_config = config::load_config_from(project_root);
    let state = config::load_state(project_root);

    let idx = find_issue_index(&state.issues, issue_id)
        .ok_or_else(|| anyhow::anyhow!("Issue '{}' not found", issue_id))?;
    let issue = state.issues[idx].clone();

    let session_name = issue.session_name(&app_config.project_name);
    let session_killed = agent::terminate_session(project_root, &session_name)?;

    let mut teardown_failed = None;
    let worktree_removed = match issue.worktree.as_deref() {
        Some(dir) => {
            let removal = if force {
                worktree::Removal::Force
            } else {
                worktree::Removal::Safe
            };
            teardown_failed =
                worktree::remove_worktree_in(&app_config, &issue.id, dir, removal)?.teardown_failed;
            Some(dir.to_string())
        }
        None => None,
    };

    // Reload state so we don't clobber concurrent updates made while the
    // teardown script and git removal were running.
    let mut state = config::load_state(project_root);
    if let Some(saved) = state.issues.iter_mut().find(|i| i.id == issue.id) {
        saved.detach_worktree();
        saved.move_to_column(Column::Done, now_epoch());
    }
    config::save_state(&state, project_root)?;

    Ok(ArchiveReport {
        issue_id: issue.id,
        title: issue.title,
        session_name,
        session_killed,
        worktree_removed,
        teardown_failed,
    })
}

/// Load state and return a JSON snapshot of all issues (for machine consumption).
#[allow(dead_code)] // Useful debugging/scripting utility; not yet wired to a CLI subcommand
pub fn dump_state(project_root: &Path) -> anyhow::Result<String> {
    let state = config::load_state(project_root);
    Ok(serde_json::to_string_pretty(&state)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LinkedLinear;
    use std::fs;
    use tempfile::TempDir;

    fn setup_project() -> TempDir {
        let dir = TempDir::new().unwrap();
        let bork_dir = dir.path().join(".bork");
        fs::create_dir_all(&bork_dir).unwrap();
        fs::write(
            bork_dir.join("config.toml"),
            "project_name = \"test\"\nagent_kind = \"opencode\"\n",
        )
        .unwrap();
        fs::write(bork_dir.join("state.json"), r#"{"issues":[]}"#).unwrap();
        dir
    }

    fn config_with_mode(agent_mode: Option<AgentMode>) -> config::AppConfig {
        config::AppConfig {
            agent_mode,
            ..config::AppConfig::default()
        }
    }

    #[test]
    fn default_mode_is_yolo_for_agents_that_support_it() {
        let config = config_with_mode(None);
        assert_eq!(
            default_agent_mode(&config, AgentKind::Claude),
            AgentMode::Yolo
        );
        assert_eq!(
            default_agent_mode(&config, AgentKind::Codex),
            AgentMode::Yolo
        );
    }

    #[test]
    fn default_mode_is_build_without_yolo_support() {
        let config = config_with_mode(None);
        assert_eq!(
            default_agent_mode(&config, AgentKind::OpenCode),
            AgentMode::Build
        );
    }

    #[test]
    fn default_mode_uses_configured_default_mode() {
        let config = config_with_mode(Some(AgentMode::Plan));
        assert_eq!(
            default_agent_mode(&config, AgentKind::Claude),
            AgentMode::Plan
        );
    }

    #[test]
    fn create_issue_defaults_to_yolo_without_configured_mode() {
        let dir = setup_project();
        let issue = create_issue(
            dir.path(),
            CreateOptions {
                title: "t".into(),
                column: None,
                agent_kind: Some(AgentKind::Claude),
                agent_mode: None,
                prompt: None,
                model: None,
                kind: None,
            },
        )
        .unwrap();
        assert_eq!(issue.agent_mode, AgentMode::Yolo);
    }

    #[test]
    fn next_id_empty() {
        assert_eq!(next_issue_id(&[], &[], "bork"), "bork-1");
    }

    #[test]
    fn next_id_increments() {
        let issues = vec![
            test_issue("bork-1", Column::Todo),
            test_issue("bork-3", Column::Todo),
        ];
        assert_eq!(next_issue_id(&issues, &[], "bork"), "bork-4");
    }

    #[test]
    fn next_id_ignores_non_matching_prefix() {
        let issues = vec![test_issue("vil-123", Column::Todo)];
        assert_eq!(next_issue_id(&issues, &[], "bork"), "bork-1");
    }

    #[test]
    fn next_id_after_skips_offset_slots() {
        let issues = vec![test_issue("bork-2", Column::Todo)];
        assert_eq!(next_issue_id_after(&issues, &[], "bork", 0), "bork-3");
        assert_eq!(next_issue_id_after(&issues, &[], "bork", 2), "bork-5");
    }

    #[test]
    fn concurrent_creates_get_distinct_ids_and_keep_every_issue() {
        const CREATORS: usize = 12;
        let dir = setup_project();
        let root = dir.path();
        let start = std::sync::Barrier::new(CREATORS);

        std::thread::scope(|scope| {
            for n in 0..CREATORS {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    create_issue(root, titled(format!("Creator {n}"))).unwrap();
                });
            }
        });

        let state = config::load_state(root);
        let ids: HashSet<&str> = state.issues.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(state.issues.len(), CREATORS);
        assert_eq!(ids.len(), CREATORS);
    }

    #[test]
    fn creates_racing_start_saves_keep_every_issue_and_launch() {
        const STARTERS: usize = 6;
        const CREATORS: usize = 6;
        let dir = setup_project();
        let root = dir.path();
        let started: Vec<Issue> = (0..STARTERS)
            .map(|n| create_issue(root, titled(format!("Started {n}"))).unwrap())
            .collect();
        let start = std::sync::Barrier::new(STARTERS + CREATORS);

        std::thread::scope(|scope| {
            for issue in &started {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    record_start(
                        root,
                        issue,
                        Some(format!("session-{}", issue.id)),
                        None,
                        false,
                    )
                    .unwrap();
                });
            }
            for n in 0..CREATORS {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    create_issue(root, titled(format!("Creator {n}"))).unwrap();
                });
            }
        });

        let state = config::load_state(root);
        let ids: HashSet<&str> = state.issues.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(state.issues.len(), STARTERS + CREATORS);
        assert_eq!(ids.len(), STARTERS + CREATORS);
        for launched in &started {
            let saved = state.issues.iter().find(|i| i.id == launched.id).unwrap();
            assert_eq!(saved.column, Column::InProgress);
            assert_eq!(
                saved.current_session_id(),
                Some(format!("session-{}", launched.id).as_str())
            );
        }
    }

    fn titled(title: String) -> CreateOptions {
        CreateOptions {
            title,
            column: None,
            agent_kind: None,
            agent_mode: None,
            prompt: None,
            model: None,
            kind: None,
        }
    }

    #[test]
    fn list_table_handles_non_ascii_titles() {
        // Regression: byte-slice truncation panicked on multi-byte UTF-8.
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Fix résumé parsing — naïve solution breaks on émojis 🎉🎉🎉🎉🎉🎉🎉".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        assert!(output.contains("test-1"));
    }

    #[test]
    fn create_and_list() {
        let dir = setup_project();
        let root = dir.path();

        let issue = create_issue(
            root,
            CreateOptions {
                title: "Test issue".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: Some("Do the thing".into()),
                kind: None,
            },
        )
        .unwrap();

        assert_eq!(issue.id, "test-1");
        assert_eq!(issue.title, "Test issue");
        assert_eq!(issue.column, Column::Todo);
        assert_eq!(issue.prompt, Some("Do the thing".into()));

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        assert!(output.contains("test-1"));
        assert!(output.contains("Test issue"));
    }

    #[test]
    fn create_in_done_sets_done_at() {
        let dir = setup_project();

        let issue = create_issue(
            dir.path(),
            CreateOptions {
                title: "Done issue".into(),
                column: Some(Column::Done),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert!(issue.done_at.is_some());
    }

    #[test]
    fn update_fields() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Original".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: None,
                title: Some("Updated title".into()),
                column: Some(Column::InProgress),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert_eq!(updated.title, "Updated title");
        assert_eq!(updated.column, Column::InProgress);
    }

    #[test]
    fn update_to_done_sets_done_at() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Move me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: None,
                title: None,
                column: Some(Column::Done),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert!(updated.done_at.is_some());
    }

    #[test]
    fn update_from_done_clears_done_at() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Done then not".into(),
                column: Some(Column::Done),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: None,
                title: None,
                column: Some(Column::Todo),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert!(updated.done_at.is_none());
    }

    #[test]
    fn update_kind_to_orchestrator_clears_stale_state() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Convert me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        // Simulate an issue that already ran: worktree, session, and a PR link.
        let mut state = config::load_state(root);
        state.issues[0].worktree = Some("test-1-convert-me".into());
        let agent = state.issues[0].agent_kind;
        state.issues[0].sessions.insert(agent, "ses_abc".into());
        state.issues[0]
            .github_pr_links
            .push(crate::types::LinkedGithubPr {
                number: 42,
                imported: false,
                import_source: None,
            });
        config::save_state(&state, root).unwrap();

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                title: None,
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: Some(IssueKind::Orchestrator),
                session: None,
            },
        )
        .unwrap();

        assert_eq!(updated.kind, IssueKind::Orchestrator);
        assert!(updated.worktree.is_none());
        assert!(updated.sessions.is_empty());
        assert!(updated.github_pr_links.is_empty());
    }

    fn create_claude_with_model(root: &Path) -> Issue {
        create_issue(
            root,
            CreateOptions {
                title: "Review".into(),
                agent_kind: Some(AgentKind::Claude),
                model: Some("sonnet".into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn create_stores_model() {
        let dir = setup_project();
        let issue = create_claude_with_model(dir.path());
        assert_eq!(issue.model.as_deref(), Some("sonnet"));
        let state = config::load_state(dir.path());
        assert_eq!(state.issues[0].model.as_deref(), Some("sonnet"));
    }

    #[test]
    fn create_rejects_model_for_unsupported_agent() {
        // opencode has no --model flag. An explicit --agent is kept even when
        // that agent isn't installed.
        let dir = setup_project();
        let err = create_issue(
            dir.path(),
            CreateOptions {
                title: "Nope".into(),
                agent_kind: Some(AgentKind::OpenCode),
                model: Some("sonnet".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("opencode doesn't support --model"));
        assert!(config::load_state(dir.path()).issues.is_empty());
    }

    #[test]
    fn create_rejects_blank_or_flag_like_model() {
        let dir = setup_project();
        for model in ["", "  ", "--dangerously-skip-permissions"] {
            let result = create_issue(
                dir.path(),
                CreateOptions {
                    title: "Nope".into(),
                    agent_kind: Some(AgentKind::Claude),
                    model: Some(model.into()),
                    ..Default::default()
                },
            );
            assert!(result.is_err(), "{model:?} was accepted");
        }
    }

    #[test]
    fn update_sets_and_clears_model() {
        let dir = setup_project();
        let root = dir.path();
        create_claude_with_model(root);

        let set = |model: &str| {
            update_issue(
                root,
                "test-1",
                UpdateOptions {
                    model: Some(model.into()),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        assert_eq!(set("opus").model.as_deref(), Some("opus"));
        assert_eq!(set("").model, None);
    }

    #[test]
    fn update_agent_clears_model_unless_given() {
        let dir = setup_project();
        let root = dir.path();
        create_claude_with_model(root);

        let switched = update_issue(
            root,
            "test-1",
            UpdateOptions {
                agent_kind: Some(AgentKind::Codex),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(switched.model, None);

        let both = update_issue(
            root,
            "test-1",
            UpdateOptions {
                agent_kind: Some(AgentKind::Claude),
                model: Some("haiku".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(both.agent_kind, AgentKind::Claude);
        assert_eq!(both.model.as_deref(), Some("haiku"));
    }

    #[test]
    fn update_rejects_model_for_unsupported_agent() {
        let dir = setup_project();
        let root = dir.path();
        create_claude_with_model(root);

        let result = update_issue(
            root,
            "test-1",
            UpdateOptions {
                agent_kind: Some(AgentKind::OpenCode),
                model: Some("sonnet".into()),
                ..Default::default()
            },
        );
        assert!(result.is_err());
        // Nothing was saved: still claude on sonnet.
        let issue = &config::load_state(root).issues[0];
        assert_eq!(issue.agent_kind, AgentKind::Claude);
        assert_eq!(issue.model.as_deref(), Some("sonnet"));
    }

    fn issue_without_session(root: &Path, agent: AgentKind) -> Issue {
        create_issue(
            root,
            CreateOptions {
                title: "Launch by hand".into(),
                agent_kind: Some(agent),
                ..Default::default()
            },
        )
        .unwrap();
        config::load_state(root).issues.remove(0)
    }

    fn issue_with_session(root: &Path, agent: AgentKind, sid: &str) -> Issue {
        issue_without_session(root, agent);
        edit_stored_issue(root, |issue| {
            issue.sessions.insert(agent, sid.into());
        });
        config::load_state(root).issues.remove(0)
    }

    /// Change the stored issue after the launch took its snapshot.
    fn edit_stored_issue(root: &Path, edit: impl FnOnce(&mut Issue)) {
        let mut state = config::load_state(root);
        edit(&mut state.issues[0]);
        config::save_state(&state, root).unwrap();
    }

    #[test]
    fn record_launch_drops_a_lost_session_with_no_new_id() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::OpenCode, "ses_dead");

        record_launch(root, &launched, None, None, false, true).unwrap();
        assert_eq!(
            config::load_state(root).issues[0].current_session_id(),
            None
        );
    }

    #[test]
    fn record_launch_keeps_a_session_stored_after_the_launch_began() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::OpenCode, "ses_dead");

        edit_stored_issue(root, |issue| {
            issue
                .sessions
                .insert(AgentKind::OpenCode, "ses_newer".into());
        });

        record_launch(root, &launched, None, None, false, true).unwrap();
        assert_eq!(
            config::load_state(root).issues[0].current_session_id(),
            Some("ses_newer")
        );
    }

    #[test]
    fn record_launch_keeps_a_live_session_with_no_new_id() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::OpenCode, "ses_live");

        record_launch(root, &launched, None, None, false, false).unwrap();
        assert_eq!(
            config::load_state(root).issues[0].current_session_id(),
            Some("ses_live")
        );
    }

    #[test]
    fn record_launch_replaces_a_lost_session_with_the_new_id() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::Claude, "dead-uuid");

        record_launch(root, &launched, Some("new-uuid".into()), None, false, true).unwrap();
        assert_eq!(
            config::load_state(root).issues[0].current_session_id(),
            Some("new-uuid")
        );
    }

    #[test]
    fn record_launch_keeps_other_agents_sessions() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::OpenCode, "ses_dead");
        edit_stored_issue(root, |issue| {
            issue.sessions.insert(AgentKind::Claude, "uuid-1".into());
        });

        record_launch(root, &launched, None, None, false, true).unwrap();
        let sessions = &config::load_state(root).issues[0].sessions;
        assert!(!sessions.contains_key(&AgentKind::OpenCode));
        assert_eq!(
            sessions.get(&AgentKind::Claude).map(String::as_str),
            Some("uuid-1")
        );
    }

    // Issues with a stored session load with `setup_ran` already set (legacy
    // migration), so the `setup_ran` tests start from an issue without one.

    #[test]
    fn record_launch_marks_setup_ran_without_a_session_id() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_without_session(root, AgentKind::OpenCode);
        assert!(!launched.setup_ran);

        record_launch(root, &launched, None, None, true, false).unwrap();
        let issue = &config::load_state(root).issues[0];
        assert!(issue.setup_ran);
        assert!(issue.sessions.is_empty());
    }

    #[test]
    fn record_launch_ignores_a_launch_from_before_a_kind_change() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_without_session(root, AgentKind::OpenCode);
        edit_stored_issue(root, |issue| issue.kind = IssueKind::NonAgentic);

        record_launch(root, &launched, Some("ses_new".into()), None, true, false).unwrap();
        let issue = &config::load_state(root).issues[0];
        assert!(!issue.setup_ran);
        assert!(issue.sessions.is_empty());
    }

    #[test]
    fn record_launch_after_an_agent_change_keeps_setup_ran_only() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_without_session(root, AgentKind::OpenCode);
        edit_stored_issue(root, |issue| issue.agent_kind = AgentKind::Claude);

        record_launch(root, &launched, Some("ses_new".into()), None, true, false).unwrap();
        let issue = &config::load_state(root).issues[0];
        assert!(issue.setup_ran);
        assert!(issue.sessions.is_empty());
    }

    #[test]
    fn record_launch_after_an_agent_change_keeps_the_lost_session() {
        let dir = setup_project();
        let root = dir.path();
        let launched = issue_with_session(root, AgentKind::OpenCode, "ses_dead");
        edit_stored_issue(root, |issue| issue.agent_kind = AgentKind::Claude);

        record_launch(root, &launched, None, None, false, true).unwrap();
        assert_eq!(
            config::load_state(root).issues[0]
                .sessions
                .get(&AgentKind::OpenCode)
                .map(String::as_str),
            Some("ses_dead")
        );
    }

    #[test]
    fn reset_session_forgets_only_the_chosen_agent() {
        let dir = setup_project();
        let root = dir.path();
        create_issue(
            root,
            CreateOptions {
                title: "Lost session".into(),
                agent_kind: Some(AgentKind::OpenCode),
                ..Default::default()
            },
        )
        .unwrap();

        let mut state = config::load_state(root);
        state.issues[0]
            .sessions
            .insert(AgentKind::OpenCode, "ses_abc".into());
        state.issues[0]
            .sessions
            .insert(AgentKind::Claude, "uuid-1".into());
        config::save_state(&state, root).unwrap();

        let reset = reset_session(root, "test-1", None).unwrap();
        assert_eq!(reset.agent, AgentKind::OpenCode);
        assert!(reset.removed);

        let sessions = &config::load_state(root).issues[0].sessions;
        assert!(!sessions.contains_key(&AgentKind::OpenCode));
        assert_eq!(
            sessions.get(&AgentKind::Claude).map(String::as_str),
            Some("uuid-1")
        );

        let again = reset_session(root, "test-1", Some(AgentKind::Codex)).unwrap();
        assert!(!again.removed);
    }

    #[test]
    fn update_session_attaches_to_the_current_agent() {
        let dir = setup_project();
        let root = dir.path();
        issue_with_session(root, AgentKind::OpenCode, "ses_old");
        edit_stored_issue(root, |issue| {
            issue.sessions.insert(AgentKind::Claude, "uuid-1".into());
        });

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: Some(" ses_recovered ".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let stored = &config::load_state(root).issues[0];
        assert_eq!(stored.current_session_id(), Some("ses_recovered"));
        assert_eq!(
            stored.sessions.get(&AgentKind::Claude).map(String::as_str),
            Some("uuid-1")
        );
        assert_eq!(updated.current_session_id(), Some("ses_recovered"));
    }

    #[test]
    fn update_session_keeps_setup_pending_for_a_fresh_worktree() {
        let dir = setup_project();
        let root = dir.path();
        issue_without_session(root, AgentKind::OpenCode);
        edit_stored_issue(root, |issue| issue.worktree = Some("test-1-fresh".into()));

        update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: Some("ses_recovered".into()),
                ..Default::default()
            },
        )
        .unwrap();

        // Reloading must not treat the attached session as proof setup ran.
        assert!(!config::load_state(root).issues[0].setup_ran);
    }

    #[test]
    fn update_session_with_agent_attaches_to_the_new_agent() {
        let dir = setup_project();
        let root = dir.path();
        issue_with_session(root, AgentKind::Claude, "uuid-1");

        update_issue(
            root,
            "test-1",
            UpdateOptions {
                agent_kind: Some(AgentKind::OpenCode),
                session: Some("ses_recovered".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let sessions = &config::load_state(root).issues[0].sessions;
        assert_eq!(
            sessions.get(&AgentKind::OpenCode).map(String::as_str),
            Some("ses_recovered")
        );
        assert_eq!(
            sessions.get(&AgentKind::Claude).map(String::as_str),
            Some("uuid-1")
        );
    }

    #[test]
    fn update_session_survives_a_kind_change_that_clears_sessions() {
        let dir = setup_project();
        let root = dir.path();
        issue_with_session(root, AgentKind::OpenCode, "ses_old");

        update_issue(
            root,
            "test-1",
            UpdateOptions {
                kind: Some(IssueKind::Orchestrator),
                session: Some("ses_orch".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let stored = &config::load_state(root).issues[0];
        assert_eq!(stored.kind, IssueKind::Orchestrator);
        assert_eq!(stored.current_session_id(), Some("ses_orch"));
    }

    #[test]
    fn update_session_rejects_a_todo_issue_and_saves_nothing() {
        let dir = setup_project();
        let root = dir.path();
        issue_without_session(root, AgentKind::OpenCode);
        edit_stored_issue(root, |issue| issue.kind = IssueKind::NonAgentic);

        let err = update_issue(
            root,
            "test-1",
            UpdateOptions {
                title: Some("Renamed".into()),
                session: Some("ses_x".into()),
                ..Default::default()
            },
        )
        .unwrap_err();

        assert!(err.to_string().contains("only agentic issues"));
        let stored = &config::load_state(root).issues[0];
        assert!(stored.sessions.is_empty());
        assert_eq!(stored.title, "Launch by hand");
    }

    #[test]
    fn update_session_rejects_switching_to_todo_in_the_same_update() {
        let dir = setup_project();
        let root = dir.path();
        issue_without_session(root, AgentKind::OpenCode);

        let result = update_issue(
            root,
            "test-1",
            UpdateOptions {
                kind: Some(IssueKind::NonAgentic),
                session: Some("ses_x".into()),
                ..Default::default()
            },
        );

        assert!(result.is_err());
        let stored = &config::load_state(root).issues[0];
        assert_eq!(stored.kind, IssueKind::Agentic);
        assert!(stored.sessions.is_empty());
    }

    #[test]
    fn update_session_rejects_an_empty_id() {
        let dir = setup_project();
        let root = dir.path();
        issue_with_session(root, AgentKind::OpenCode, "ses_old");

        let err = update_issue(
            root,
            "test-1",
            UpdateOptions {
                session: Some("  ".into()),
                ..Default::default()
            },
        )
        .unwrap_err();

        assert!(err.to_string().contains("reset-session"));
        assert_eq!(
            config::load_state(root).issues[0].current_session_id(),
            Some("ses_old")
        );
    }

    #[test]
    fn attach_session_rejects_a_session_the_agent_does_not_have() {
        let mut issue = Issue::new("test-1", "Recreated", Column::Todo, AgentKind::Claude);

        let err = attach_session(&mut issue, "uuid-gone".into(), |_, _| false).unwrap_err();

        assert!(err.to_string().contains("uuid-gone"));
        assert!(issue.sessions.is_empty());
    }

    #[test]
    fn attach_session_checks_the_issues_agent() {
        let mut issue = Issue::new("test-1", "Recreated", Column::Todo, AgentKind::Claude);

        let kills = attach_session(&mut issue, "uuid-1".into(), |agent, sid| {
            agent == AgentKind::Claude && sid == "uuid-1"
        })
        .unwrap();

        assert!(kills);
        assert_eq!(issue.current_session_id(), Some("uuid-1"));
    }

    #[test]
    fn update_agent_keeps_stored_sessions() {
        let dir = setup_project();
        let root = dir.path();
        create_issue(
            root,
            CreateOptions {
                title: "Switch me".into(),
                agent_kind: Some(AgentKind::OpenCode),
                ..Default::default()
            },
        )
        .unwrap();

        let mut state = config::load_state(root);
        state.issues[0]
            .sessions
            .insert(AgentKind::OpenCode, "ses_abc".into());
        config::save_state(&state, root).unwrap();

        let updated = update_issue(
            root,
            "test-1",
            UpdateOptions {
                agent_kind: Some(AgentKind::Claude),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(updated.agent_kind, AgentKind::Claude);
        // The old agent's session survives the switch and resumes on switch-back.
        assert_eq!(
            updated
                .sessions
                .get(&AgentKind::OpenCode)
                .map(String::as_str),
            Some("ses_abc")
        );
        // The new agent has no session yet, so the next launch starts fresh.
        assert_eq!(updated.current_session_id(), None);
    }

    #[test]
    fn attach_pr_rejects_orchestrator_issue() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Coordinate".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: Some(IssueKind::Orchestrator),
            },
        )
        .unwrap();

        let result = attach_pr(root, "test-1", 42);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("orchestrator and mission issues have no PR links"));

        let state = config::load_state(root);
        assert!(state.issues[0].github_pr_links.is_empty());
    }

    #[test]
    fn delete_removes_issue() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Delete me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let status_dir = config::agent_status_dir(root);
        fs::create_dir_all(&status_dir).unwrap();
        let status_file = status_dir.join("test-test-1.json");
        let prompt_file = status_dir.join("prompt-test-test-1.txt");
        fs::write(&status_file, "{}").unwrap();
        fs::write(&prompt_file, "prompt").unwrap();

        let deleted = delete_issue(root, "test-1").unwrap();
        assert_eq!(deleted.title, "Delete me");
        assert!(!status_file.exists());
        assert!(!prompt_file.exists());

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        assert_eq!(output, "No issues found.");
    }

    #[test]
    fn delete_and_archive_keep_the_saved_plans_until_purge() {
        let dir = setup_project();
        let root = dir.path();
        crate::issue_plan::test_support::enable_backups(root);
        for title in ["Delete me", "Archive me"] {
            create_issue(
                root,
                CreateOptions {
                    title: title.into(),
                    column: None,
                    agent_kind: None,
                    agent_mode: None,
                    prompt: None,
                    model: None,
                    kind: None,
                },
            )
            .unwrap();
        }
        for id in ["test-1", "test-2"] {
            fs::create_dir_all(root.join("plans").join(id)).unwrap();
            fs::write(root.join("plans").join(id).join("planning.md"), id).unwrap();
        }

        delete_issue(root, "test-1").unwrap();
        archive_issue(root, "test-2", false).unwrap();
        assert!(root.join("plans/test-1/planning.md").exists());
        assert!(root.join("plans/test-2/planning.md").exists());

        let purged = purge_deleted(root, PurgeTarget::One("test-1")).unwrap();
        assert_eq!(purged[0].issue.id, "test-1");
        assert!(!root.join("plans/test-1").exists());
        assert!(root.join("plans/test-2/planning.md").exists());
    }

    fn create_titled(root: &Path, title: &str) -> Issue {
        create_issue(
            root,
            CreateOptions {
                title: title.into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                prompt: None,
                model: None,
                kind: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn restore_after_delete_brings_back_the_issue_and_both_sides_of_links() {
        let dir = setup_project();
        let root = dir.path();
        for title in ["Orchestrator", "Sub one", "Sub two"] {
            create_titled(root, title);
        }
        link_issues(root, "test-1", "test-2").unwrap();
        link_issues(root, "test-1", "test-3").unwrap();
        let before = config::load_state(root).issues[0].clone();

        delete_issue(root, "test-1").unwrap();
        let state = config::load_state(root);
        assert!(state.issues.iter().all(|i| i.linked_issues.is_empty()));
        assert_eq!(state.deleted_issues[0].issue, before);

        let restored = restore_issue(root, "TEST-1").unwrap();
        assert_eq!(restored, before);
        let state = config::load_state(root);
        assert!(state.deleted_issues.is_empty());
        assert_eq!(state.issues.len(), 3);
        for id in ["test-2", "test-3"] {
            let other = state.issues.iter().find(|i| i.id == id).unwrap();
            assert_eq!(other.linked_issues, vec!["test-1".to_string()]);
        }
    }

    #[test]
    fn restore_keeps_links_between_deleted_issues_in_either_order() {
        for restore_order in [["test-1", "test-2"], ["test-2", "test-1"]] {
            let dir = setup_project();
            let root = dir.path();
            create_titled(root, "A");
            create_titled(root, "B");
            link_issues(root, "test-1", "test-2").unwrap();
            delete_issue(root, "test-1").unwrap();
            delete_issue(root, "test-2").unwrap();

            for id in restore_order {
                restore_issue(root, id).unwrap();
            }
            let state = config::load_state(root);
            let links = |id: &str| {
                let issue = state.issues.iter().find(|i| i.id == id).unwrap();
                issue.linked_issues.clone()
            };
            assert_eq!(
                links("test-1"),
                vec!["test-2".to_string()],
                "{restore_order:?}"
            );
            assert_eq!(
                links("test-2"),
                vec!["test-1".to_string()],
                "{restore_order:?}"
            );
        }
    }

    #[test]
    fn restore_drops_links_to_issues_that_are_gone() {
        let dir = setup_project();
        let root = dir.path();
        for title in ["A", "B", "C"] {
            create_titled(root, title);
        }
        link_issues(root, "test-1", "test-2").unwrap();
        link_issues(root, "test-1", "test-3").unwrap();
        delete_issue(root, "test-1").unwrap();
        delete_issue(root, "test-3").unwrap();
        purge_deleted(root, PurgeTarget::One("test-3")).unwrap();

        let restored = restore_issue(root, "test-1").unwrap();
        assert_eq!(restored.linked_issues, vec!["test-2".to_string()]);
    }

    #[test]
    fn restore_fails_for_an_unknown_id() {
        let dir = setup_project();
        assert!(restore_issue(dir.path(), "test-9").is_err());
    }

    #[test]
    fn restore_refuses_an_id_already_on_the_board() {
        let mut issues = vec![test_issue("bork-1", Column::Todo)];
        let mut deleted = vec![DeletedIssue {
            issue: test_issue("bork-1", Column::Done),
            deleted_at: 5,
        }];
        assert!(restore_deleted(&mut issues, &mut deleted, "bork-1", None).is_err());
        assert_eq!(deleted.len(), 1);
    }

    #[test]
    fn new_issue_never_takes_a_deleted_issues_id() {
        let dir = setup_project();
        let root = dir.path();
        create_titled(root, "A");
        create_titled(root, "B");
        delete_issue(root, "test-2").unwrap();
        assert_eq!(create_titled(root, "C").id, "test-3");
    }

    #[test]
    fn take_expired_keeps_entries_inside_the_window() {
        let day = 86_400;
        let entry = |id: &str, deleted_at: u64| DeletedIssue {
            issue: test_issue(id, Column::Todo),
            deleted_at,
        };
        let now = 100 * day;
        let mut deleted = vec![entry("old", now - 31 * day), entry("new", now - 29 * day)];
        let expired = take_expired(&mut deleted, now, 30);
        assert_eq!(expired[0].issue.id, "old");
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].issue.id, "new");
    }

    #[test]
    fn purge_all_and_expired() {
        let dir = setup_project();
        let root = dir.path();
        create_titled(root, "A");
        create_titled(root, "B");
        delete_issue(root, "test-1").unwrap();
        delete_issue(root, "test-2").unwrap();

        assert!(purge_deleted(root, PurgeTarget::Expired)
            .unwrap()
            .is_empty());
        fs::write(
            root.join(".bork/config.toml"),
            "project_name = \"test\"\nkeep_deleted_days = 0\n",
        )
        .unwrap();
        assert_eq!(purge_deleted(root, PurgeTarget::Expired).unwrap().len(), 2);

        let c = create_titled(root, "C");
        delete_issue(root, &c.id).unwrap();
        assert_eq!(purge_deleted(root, PurgeTarget::All).unwrap().len(), 1);
        assert!(config::load_state(root).deleted_issues.is_empty());
    }

    #[test]
    fn list_deleted_shows_restorable_issues() {
        let dir = setup_project();
        let root = dir.path();
        assert_eq!(list_deleted(root, false).unwrap(), "No deleted issues.");
        create_titled(root, "Goalie duty");
        delete_issue(root, "test-1").unwrap();

        let table = list_deleted(root, false).unwrap();
        assert!(table.starts_with("ID"));
        assert!(table.contains("test-1  Goalie duty"));
        let json: serde_json::Value =
            serde_json::from_str(&list_deleted(root, true).unwrap()).unwrap();
        assert_eq!(json[0]["issue"]["id"], "test-1");
        assert!(json[0]["deleted_at"].as_u64().is_some());
    }

    #[test]
    fn delete_nonexistent_fails() {
        let dir = setup_project();
        assert!(delete_issue(dir.path(), "nope-99").is_err());
    }

    #[test]
    fn show_human_readable() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Show me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: Some("A prompt".into()),
                kind: None,
            },
        )
        .unwrap();

        let output = show_issue(root, "test-1", false).unwrap();
        assert!(output.contains("ID:       test-1"));
        assert!(output.contains("Title:    Show me"));
        assert!(output.contains("Prompt:   A prompt"));
    }

    #[test]
    fn show_json() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "JSON me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let output = show_issue(root, "test-1", true).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed["id"], "test-1");
        assert_eq!(parsed["title"], "JSON me");
    }

    #[test]
    fn list_filter_by_column() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Todo issue".into(),
                column: Some(Column::Todo),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();
        create_issue(
            root,
            CreateOptions {
                title: "InProgress issue".into(),
                column: Some(Column::InProgress),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: Some(Column::Todo),
                json: false,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        assert!(output.contains("Todo issue"));
        assert!(!output.contains("InProgress issue"));
    }

    #[test]
    fn list_json() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "JSON list".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: true,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["id"], "test-1");
    }

    #[test]
    fn attach_linear_sets_identifier() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Link to Linear".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let updated = attach_linear(root, "test-1", LinkedLinear::bare("vil-456")).unwrap();
        assert_eq!(updated.linear_links.len(), 1);
        assert_eq!(updated.linear_links[0].identifier, "VIL-456");
    }

    #[test]
    fn attach_linear_again_fills_in_a_missing_url() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);
        attach_linear(root, "test-1", LinkedLinear::bare("VIL-456")).unwrap();

        let found = LinkedLinear {
            id: "uuid".into(),
            url: "https://linear.app/acme/issue/VIL-456/title".into(),
            ..LinkedLinear::bare("VIL-456")
        };
        let updated = attach_linear(root, "test-1", found.clone()).unwrap();

        assert_eq!(updated.linear_links, vec![found]);
    }

    #[test]
    fn attach_pr_sets_number() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Link to PR".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let updated = attach_pr(root, "test-1", 42).unwrap();
        assert_eq!(updated.github_pr_links.len(), 1);
        assert_eq!(updated.github_pr_links[0].number, 42);
    }

    /// Rex's palette (`rex_board.lua`) reads these keys from
    /// `bork issue list --json`.
    #[test]
    fn list_json_keeps_the_keys_the_rex_palette_reads() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Palette card".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                prompt: None,
                model: None,
                kind: None,
            },
        )
        .unwrap();
        attach_pr(root, "test-1", 42).unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: true,
                linked: None,
                mission: None,
            },
        )
        .unwrap();
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&output).unwrap();
        let card = &parsed[0];
        assert_eq!(card["id"], "test-1");
        assert_eq!(card["title"], "Palette card");
        assert!(card["column"].is_string());
        assert_eq!(card["github_pr_links"][0]["number"], 42);
    }

    #[test]
    fn update_nonexistent_fails() {
        let dir = setup_project();
        let result = update_issue(
            dir.path(),
            "nope-1",
            UpdateOptions {
                session: None,
                title: Some("X".into()),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn case_insensitive_lookup() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Case test".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert!(show_issue(root, "TEST-1", false).is_ok());
    }

    #[test]
    fn archive_without_worktree_moves_to_done() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Archive me".into(),
                column: Some(Column::InProgress),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let report = archive_issue(root, "test-1", false).unwrap();
        assert_eq!(report.issue_id, "test-1");
        assert_eq!(report.title, "Archive me");
        assert!(report.worktree_removed.is_none());

        let state = config::load_state(root);
        let issue = state.issues.iter().find(|i| i.id == "test-1").unwrap();
        assert_eq!(issue.column, Column::Done);
        assert!(issue.done_at.is_some());
        assert!(issue.worktree.is_none());
    }

    #[test]
    fn archive_orchestrator_issue_moves_to_done() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Coordinate".into(),
                column: Some(Column::InProgress),
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: Some(IssueKind::Orchestrator),
            },
        )
        .unwrap();

        let report = archive_issue(root, "test-1", false).unwrap();
        assert!(report.worktree_removed.is_none());

        let state = config::load_state(root);
        let issue = state.issues.iter().find(|i| i.id == "test-1").unwrap();
        assert_eq!(issue.column, Column::Done);
        assert_eq!(issue.kind, IssueKind::Orchestrator);
    }

    #[test]
    fn archive_nonexistent_fails() {
        let dir = setup_project();
        assert!(archive_issue(dir.path(), "nope-99", false).is_err());
    }

    #[test]
    fn archive_is_case_insensitive() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Case test".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        assert!(archive_issue(root, "TEST-1", false).is_ok());
    }

    #[test]
    fn move_issue_changes_column() {
        let dir = setup_project();
        let root = dir.path();

        create_issue(
            root,
            CreateOptions {
                title: "Move me".into(),
                column: None,
                agent_kind: None,
                agent_mode: None,
                model: None,
                prompt: None,
                kind: None,
            },
        )
        .unwrap();

        let moved = move_issue(root, "test-1", Column::CodeReview).unwrap();
        assert_eq!(moved.column, Column::CodeReview);
    }

    fn test_issue(id: &str, column: Column) -> Issue {
        Issue::new(id, format!("Test {}", id), column, AgentKind::OpenCode)
    }

    fn mission_with_member() -> Vec<Issue> {
        let mut mission = test_issue("test-1", Column::InProgress);
        mission.kind = IssueKind::Mission;
        let mut member = test_issue("test-2", Column::InProgress);
        member.mission_id = Some("test-1".into());
        vec![mission, member]
    }

    #[test]
    fn restoring_a_deleted_mission_brings_its_members_back() {
        let mut issues = mission_with_member();
        let mut deleted = Vec::new();

        soft_delete(&mut issues, &mut deleted, 0, 1_700_000_000);
        assert!(mission_of(&issues, &issues[0]).is_none());
        restore_deleted(&mut issues, &mut deleted, "test-1", None).unwrap();

        let member = issues.iter().find(|i| i.id == "test-2").unwrap();
        assert_eq!(
            mission_of(&issues, member).map(|m| m.id.as_str()),
            Some("test-1")
        );
    }

    #[test]
    fn purging_a_deleted_mission_releases_its_members() {
        let dir = setup_project();
        let root = dir.path();
        let mut state = config::AppState {
            issues: mission_with_member(),
            ..Default::default()
        };
        soft_delete(
            &mut state.issues,
            &mut state.deleted_issues,
            0,
            1_700_000_000,
        );
        config::save_state(&state, root).unwrap();

        purge_deleted(root, PurgeTarget::One("test-1")).unwrap();

        let state = config::load_state(root);
        assert_eq!(state.issues[0].mission_id, None);
    }

    fn seed_issues(root: &Path, ids: &[&str]) {
        let issues = ids.iter().map(|id| test_issue(id, Column::Todo)).collect();
        config::save_state(
            &config::AppState {
                issues,
                ..Default::default()
            },
            root,
        )
        .unwrap();
    }

    #[test]
    fn link_is_symmetric() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2"]);

        link_issues(root, "test-1", "test-2").unwrap();

        let state = config::load_state(root);
        assert!(state.issues[0].is_linked_to("test-2"));
        assert!(state.issues[1].is_linked_to("test-1"));
    }

    #[test]
    fn link_is_idempotent_and_case_insensitive() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2"]);

        link_issues(root, "test-1", "test-2").unwrap();
        link_issues(root, "TEST-1", "TEST-2").unwrap();

        let state = config::load_state(root);
        assert_eq!(state.issues[0].linked_issues.len(), 1);
        assert_eq!(state.issues[1].linked_issues.len(), 1);
    }

    #[test]
    fn link_rejects_self() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        assert!(link_issues(root, "test-1", "test-1").is_err());
    }

    #[test]
    fn link_rejects_missing_issue() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        assert!(link_issues(root, "test-1", "test-99").is_err());
    }

    #[test]
    fn unlink_removes_both_sides() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2"]);
        link_issues(root, "test-1", "test-2").unwrap();

        unlink_issues(root, "test-1", "test-2").unwrap();

        let state = config::load_state(root);
        assert!(state.issues[0].linked_issues.is_empty());
        assert!(state.issues[1].linked_issues.is_empty());
    }

    #[test]
    fn delete_strips_link_references() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2", "test-3"]);
        link_issues(root, "test-1", "test-2").unwrap();
        link_issues(root, "test-2", "test-3").unwrap();

        delete_issue(root, "test-2").unwrap();

        let state = config::load_state(root);
        assert!(state.issues.iter().all(|i| !i.is_linked_to("test-2")));
    }

    #[test]
    fn linked_component_spans_chain() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2", "test-3", "test-4"]);
        link_issues(root, "test-1", "test-2").unwrap();
        link_issues(root, "test-2", "test-3").unwrap();

        let state = config::load_state(root);
        let component = linked_component(&state.issues, "test-1");

        assert!(component.contains("test-1"));
        assert!(component.contains("test-2"));
        assert!(component.contains("test-3"));
        assert!(!component.contains("test-4"));
    }

    fn untouched_pr_import(id: &str, title: &str, number: u32) -> Issue {
        use crate::types::{LinkedGithubPr, PrImportBaseline, PrImportSource};
        Issue {
            pr_import_baseline: Some(PrImportBaseline {
                title: title.into(),
                prompt: None,
                agent_kind: AgentKind::OpenCode,
                agent_mode: crate::types::AgentMode::Plan,
                number,
                source: PrImportSource::Authored,
                linear_identifier: None,
            }),
            github_pr_links: vec![LinkedGithubPr {
                number,
                imported: true,
                import_source: Some(PrImportSource::Authored),
            }],
            ..Issue::new(id, title, Column::CodeReview, AgentKind::OpenCode)
        }
    }

    #[test]
    fn attach_linear_from_titles_links_ticketless_cards_and_keeps_imports_untouched() {
        let dir = setup_project();
        let root = dir.path();
        let imported = untouched_pr_import("test-1", "[ENG-4140] feat: tokenize", 7);
        assert!(imported.is_untouched_pr_import());
        let already_linked = Issue {
            linear_links: vec![crate::types::LinkedLinear::from_identifier("ENG-1".into())],
            ..Issue::new("test-2", "[ENG-2] fix", Column::Todo, AgentKind::OpenCode)
        };
        let board_id = Issue::new("test-3", "[TEST-9] card", Column::Todo, AgentKind::OpenCode);
        config::save_state(
            &config::AppState {
                issues: vec![imported, already_linked, board_id],
                ..Default::default()
            },
            root,
        )
        .unwrap();

        let preview = attach_linear_from_titles(root, true).unwrap();
        assert!(config::load_state(root).issues[0].linear_links.is_empty());
        let attached = attach_linear_from_titles(root, false).unwrap();

        let expected = vec![("test-1".to_string(), "ENG-4140".to_string())];
        assert_eq!(preview, expected);
        assert_eq!(attached, expected);
        let issues = config::load_state(root).issues;
        assert_eq!(issues[0].linear_identifiers(), vec!["ENG-4140"]);
        assert!(issues[0].is_untouched_pr_import());
        assert_eq!(issues[1].linear_identifiers(), vec!["ENG-1"]);
        assert!(issues[2].linear_links.is_empty());
    }

    #[test]
    fn detach_linear_removes_matching_link() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);
        attach_linear(root, "test-1", LinkedLinear::bare("VIL-1")).unwrap();
        attach_linear(root, "test-1", LinkedLinear::bare("VIL-2")).unwrap();

        let updated = detach_linear(root, "test-1", "vil-1").unwrap();

        assert_eq!(updated.linear_identifiers(), vec!["VIL-2"]);
    }

    #[test]
    fn detach_linear_errors_when_not_linked() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        assert!(detach_linear(root, "test-1", "VIL-1").is_err());
    }

    #[test]
    fn detach_pr_removes_matching_link() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);
        attach_pr(root, "test-1", 41).unwrap();
        attach_pr(root, "test-1", 42).unwrap();

        let updated = detach_pr(root, "test-1", 41).unwrap();

        assert_eq!(updated.pr_numbers(), vec![42]);
    }

    #[test]
    fn detach_pr_errors_when_not_linked() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        assert!(detach_pr(root, "test-1", 42).is_err());
    }

    #[test]
    fn clear_linear_and_pr_remove_all_links() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);
        attach_linear(root, "test-1", LinkedLinear::bare("VIL-1")).unwrap();
        attach_linear(root, "test-1", LinkedLinear::bare("VIL-2")).unwrap();
        attach_pr(root, "test-1", 42).unwrap();

        let updated = clear_linear(root, "test-1").unwrap();
        assert!(updated.linear_links.is_empty());

        let updated = clear_pr(root, "test-1").unwrap();
        assert!(updated.github_pr_links.is_empty());
    }

    #[test]
    fn list_linked_filters_to_component() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2", "test-3"]);
        link_issues(root, "test-1", "test-2").unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: Some("test-1".into()),
                mission: None,
            },
        )
        .unwrap();

        assert!(output.contains("test-1"));
        assert!(output.contains("test-2"));
        assert!(!output.contains("test-3"));
    }

    fn seed_mission(root: &Path, mission_id: &str, member_ids: &[&str]) {
        let mut ids = vec![mission_id];
        ids.extend_from_slice(member_ids);
        seed_issues(root, &ids);
        update_issue(
            root,
            mission_id,
            UpdateOptions {
                kind: Some(IssueKind::Mission),
                ..Default::default()
            },
        )
        .unwrap();
    }

    fn mission_member_ids(root: &Path, mission_id: &str) -> Vec<String> {
        let state = config::load_state(root);
        mission_members(&state.issues, mission_id)
            .map(|issue| issue.id.clone())
            .collect()
    }

    #[test]
    fn assign_mission_adds_members_case_insensitively() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2", "test-3"]);

        let mission_id =
            assign_mission(root, "TEST-1", &["test-2".into(), "Test-3".into()]).unwrap();

        assert_eq!(mission_id, "test-1");
        assert_eq!(mission_member_ids(root, "test-1"), vec!["test-2", "test-3"]);
    }

    #[test]
    fn assign_mission_rejects_a_non_orchestrator_mission() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1", "test-2"]);

        let error = assign_mission(root, "test-1", &["test-2".into()]).unwrap_err();

        assert_eq!(error.to_string(), "test-1 is not a mission");
    }

    #[test]
    fn assign_mission_rejects_nesting_missions() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);
        update_issue(
            root,
            "test-2",
            UpdateOptions {
                kind: Some(IssueKind::Mission),
                ..Default::default()
            },
        )
        .unwrap();

        let error = assign_mission(root, "test-1", &["test-2".into()]).unwrap_err();

        assert_eq!(
            error.to_string(),
            "test-2 is itself a mission, so it can't join a mission"
        );
        assert!(mission_member_ids(root, "test-1").is_empty());
    }

    #[test]
    fn set_mission_notes_mutes_and_unmutes_a_mission_only() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);

        let muted = set_mission_notes(root, "TEST-1", false).unwrap();
        assert_eq!(muted, "test-1");
        assert!(config::load_state(root).issues[0].mission_notes_off);
        set_mission_notes(root, "test-1", true).unwrap();
        assert!(!config::load_state(root).issues[0].mission_notes_off);

        let error = set_mission_notes(root, "test-2", false).unwrap_err();
        assert_eq!(error.to_string(), "test-2 is not a mission");
    }

    #[test]
    fn leave_mission_drops_membership() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();

        let issue = leave_mission(root, "test-2").unwrap();

        assert_eq!(issue.mission_id, None);
        assert!(mission_member_ids(root, "test-1").is_empty());
    }

    #[test]
    fn mission_of_ignores_a_mission_that_stopped_being_an_orchestrator() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();
        update_issue(
            root,
            "test-1",
            UpdateOptions {
                kind: Some(IssueKind::Agentic),
                ..Default::default()
            },
        )
        .unwrap();

        let state = config::load_state(root);
        let member = state.issues.iter().find(|i| i.id == "test-2").unwrap();

        assert!(mission_of(&state.issues, member).is_none());
    }

    #[test]
    fn a_member_that_becomes_an_orchestrator_leaves_the_mission() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();
        update_issue(
            root,
            "test-2",
            UpdateOptions {
                kind: Some(IssueKind::Orchestrator),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(mission_member_ids(root, "test-1").is_empty());
    }

    #[test]
    fn leave_mission_rejects_an_issue_outside_any_mission() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        let error = leave_mission(root, "test-1").unwrap_err();

        assert_eq!(error.to_string(), "test-1 is not in a mission");
    }

    #[test]
    fn add_mission_link_appends_one_line_per_link() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &[]);

        add_mission_link(root, "TEST-1", "https://chat.example/t/1", Some("kickoff")).unwrap();
        let path = add_mission_link(root, "test-1", " https://docs.example/d ", None).unwrap();

        assert_eq!(path, root.join("plans/test-1/links.md"));
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "- https://chat.example/t/1 — kickoff\n- https://docs.example/d\n"
        );
    }

    #[test]
    fn recent_mission_notes_are_newest_first_and_capped() {
        let dir = setup_project();
        let root = dir.path();
        assert!(recent_mission_notes(root, "test-1", 2).unwrap().is_empty());

        fs::create_dir_all(root.join("plans/test-1")).unwrap();
        fs::write(
            root.join("plans/test-1/notes.md"),
            "- [a] first\n- [b] second\n- [c] third\n",
        )
        .unwrap();

        assert_eq!(
            recent_mission_notes(root, "test-1", 2).unwrap(),
            vec!["[c] third", "[b] second"]
        );
    }

    #[test]
    fn mission_notes_are_stamped_with_the_local_minute() {
        let dir = setup_project();
        let root = dir.path();

        append_mission_notes(root, "test-1", &["test-2 moved to Done".into()]).unwrap();

        let written = fs::read_to_string(root.join("plans/test-1/notes.md")).unwrap();
        let (stamp, note) = written
            .strip_prefix("- [")
            .and_then(|rest| rest.split_once("] "))
            .unwrap();
        assert_eq!(note, "test-2 moved to Done\n");
        let shape: String = stamp
            .chars()
            .map(|c| if c.is_ascii_digit() { '9' } else { c })
            .collect();
        assert_eq!(shape, "9999-99-99 99:99");
    }

    #[test]
    fn add_mission_link_rejects_bad_input_and_non_missions() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);

        for (url, note) in [
            ("https://a\n- injected", None),
            ("https://a\r- injected", None),
            ("https://a", Some("one\u{2028}- injected")),
        ] {
            let error = add_mission_link(root, "test-1", url, note).unwrap_err();
            assert_eq!(error.to_string(), "link and note must each fit on one line");
        }
        let forgotten_url = add_mission_link(root, "test-1", "test-1", None);
        let non_mission = add_mission_link(root, "test-2", "https://a", None);

        assert_eq!(
            forgotten_url.unwrap_err().to_string(),
            "'test-1' doesn't look like a link; expected `[mission-id] <url>`"
        );
        assert_eq!(
            non_mission.unwrap_err().to_string(),
            "test-2 is not a mission"
        );
        assert!(!root.join("plans/test-1/links.md").exists());
    }

    #[test]
    fn handoff_request_is_one_line_naming_the_plan() {
        let request = handoff_request("bork-7");

        assert!(!request.contains('\n'));
        assert!(request.contains("plans/bork-7/planning.md"));
        assert!(request.contains("HANDOFF READY"));
    }

    #[test]
    fn mission_handoff_needs_a_running_session() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);

        let no_session = request_mission_handoff(root, "test-1").unwrap_err();
        let not_mission = request_mission_handoff(root, "test-2").unwrap_err();

        assert_eq!(
            no_session.to_string(),
            "test-1 has no running session to hand off"
        );
        assert_eq!(not_mission.to_string(), "test-2 is not a mission");
    }

    #[test]
    fn show_mission_lists_members_and_links() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2", "test-3"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();
        add_mission_link(root, "test-1", "https://chat.example/t/1", Some("kickoff")).unwrap();

        let output = show_mission(root, "test-1").unwrap();

        assert!(output.starts_with("Mission:  test-1"));
        assert!(output.contains("\ntest-2 "));
        assert!(!output.contains("test-3"));
        assert!(output.ends_with("Links:\n- https://chat.example/t/1 — kickoff"));
    }

    #[test]
    fn list_mission_rejects_a_non_mission() {
        let dir = setup_project();
        let root = dir.path();
        seed_issues(root, &["test-1"]);

        let error = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: None,
                mission: Some("test-1".into()),
            },
        )
        .unwrap_err();

        assert_eq!(error.to_string(), "test-1 is not a mission");
    }

    #[test]
    fn deleting_a_mission_leaves_its_members_outside_any_mission() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();

        delete_issue(root, "test-1").unwrap();

        let state = config::load_state(root);
        assert!(mission_of(&state.issues, &state.issues[0]).is_none());
    }

    #[test]
    fn list_mission_filters_to_members() {
        let dir = setup_project();
        let root = dir.path();
        seed_mission(root, "test-1", &["test-2", "test-3"]);
        assign_mission(root, "test-1", &["test-2".into()]).unwrap();

        let output = list_issues(
            root,
            &ListOptions {
                column: None,
                json: false,
                linked: None,
                mission: Some("test-1".into()),
            },
        )
        .unwrap();

        assert!(output.contains("test-2"));
        assert!(!output.contains("test-1 "));
        assert!(!output.contains("test-3"));
    }

    #[test]
    fn update_issue_refuses_to_change_cloud_kind() {
        let dir = setup_project();
        let mut state = config::load_state(dir.path());
        state.issues.push(Issue {
            kind: IssueKind::Cloud,
            ..Issue::new("test-1", "Cloud", Column::Todo, AgentKind::Cursor)
        });
        config::save_state(&state, dir.path()).unwrap();
        let before = fs::read_to_string(dir.path().join(".bork/state.json")).unwrap();

        let err = update_issue(
            dir.path(),
            "test-1",
            UpdateOptions {
                title: Some("renamed".to_string()),
                kind: Some(IssueKind::Agentic),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("can't change kind"), "{err}");
        let after = fs::read_to_string(dir.path().join(".bork/state.json")).unwrap();
        assert_eq!(before, after);
    }
}
