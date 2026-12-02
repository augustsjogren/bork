//! Missions: a coordinator card with member cards, the shared context in
//! `plans/<mission-id>/`, and mission control's handoff and restart.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use crate::config;
use crate::external::agent;
use crate::ops::*;
use crate::types::{Issue, IssueKind};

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

pub(crate) fn find_mission<'a>(issues: &'a [Issue], mission_id: &str) -> Option<&'a Issue> {
    let idx = find_issue_index(issues, mission_id)?;
    Some(&issues[idx]).filter(|mission| mission.kind == IssueKind::Mission)
}

pub(crate) fn require_mission<'a>(
    issues: &'a [Issue],
    mission_id: &str,
) -> anyhow::Result<&'a Issue> {
    find_mission(issues, mission_id)
        .ok_or_else(|| anyhow::anyhow!("{} is not a mission", mission_id))
}

pub(crate) fn in_mission(issues: &[Issue], issue: &Issue, mission_id: &str) -> bool {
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

pub(crate) fn mission_members<'a>(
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
pub(crate) fn breaks_line(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

pub(crate) fn mission_context_dir(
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
pub(crate) fn local_minute(unix_secs: u64) -> String {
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

pub(crate) fn agent_waits_for_approval(project_root: &Path, session_name: &str) -> bool {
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
pub(crate) fn handoff_request(mission_id: &str) -> String {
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
