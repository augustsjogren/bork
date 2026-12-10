//! Missions: a coordinator card with member cards, the shared context in
//! `plans/<mission-id>/`, and mission control's handoff and restart.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::thread;

use clap::Subcommand;

use crate::app::{ActionContext, App, InputMode, LinkPickerState, PickerPurpose, Project};
use crate::config;
use crate::external::agent;
use crate::ops::*;
use crate::types::{Column, Issue, IssueKind};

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
    if !crate::external::mux::session_exists(&session_name) {
        anyhow::bail!("{} has no running session to hand off", mission.id);
    }

    type_into_agent(project_root, &session_name, &handoff_request(&mission.id))?;
    Ok(session_name)
}

/// Type one line into the agent pane of `session_name`. The text must reach
/// the agent itself: at a shell prompt it would run as a command, and in an
/// approval menu its keys would pick options, so both are refused.
pub fn type_into_agent(project_root: &Path, session_name: &str, text: &str) -> anyhow::Result<()> {
    use crate::external::mux;

    let pane = mux::agent_pane(session_name);
    match mux::pane_current_command(&pane) {
        Some(command) if !crate::external::process::is_shell(&command) => {}
        _ => anyhow::bail!("no agent is running in {session_name}"),
    }
    if agent_waits_for_approval(project_root, session_name) {
        anyhow::bail!("the agent in {session_name} is waiting for an approval; answer it first");
    }

    mux::type_line(&pane, text)?;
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
    if crate::external::mux::current_session().as_deref() == Some(session_name.as_str()) {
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

/// The mission's own card or one of its members: what the board shows while
/// `mission_filter` names `mission_id`.
pub(crate) fn in_mission_view(issue: &Issue, mission_id: &str) -> bool {
    issue.id.eq_ignore_ascii_case(mission_id) || crate::ops::is_member_of(issue, mission_id)
}

/// How many of a mission's newest notes the notes popup shows.
const MISSION_NOTES_SHOWN: usize = 50;

impl Project {
    pub fn is_mission_filtered(&self, mission_id: &str) -> bool {
        self.mission_filter
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(mission_id))
    }

    /// Missions shown in the sidebar: orchestrators not yet in Done, in board
    /// order.
    pub fn open_missions(&self) -> impl Iterator<Item = &Issue> {
        self.issues
            .iter()
            .filter(|issue| issue.kind == IssueKind::Mission && issue.column != Column::Done)
    }
}

impl App {
    /// Sidebar rows run through every project, then the active project's
    /// open missions.
    pub fn sidebar_row_count(&self) -> usize {
        self.projects.len() + self.active_project().open_missions().count()
    }

    /// The selected sidebar row's mission, when the selection is in the
    /// Missions section.
    pub fn sidebar_selected_mission_id(&self) -> Option<String> {
        let selected = self.sidebar.as_ref()?.selected;
        let mission_row = selected.checked_sub(self.projects.len())?;
        self.active_project()
            .open_missions()
            .nth(mission_row)
            .map(|mission| mission.id.clone())
    }

    pub fn set_mission_filter(&mut self, mission_id: Option<String>) {
        let query = self.search_query.clone();
        let project = self.active_project_mut();
        project.mission_filter = mission_id;
        project.clamp_all_rows(&query);
    }

    pub(crate) fn select_sidebar_mission(&mut self, mission_id: &str) {
        let row = self
            .active_project()
            .open_missions()
            .position(|mission| mission.id.eq_ignore_ascii_case(mission_id))
            .map(|position| self.projects.len() + position);
        if let (Some(sidebar), Some(row)) = (self.sidebar.as_mut(), row) {
            sidebar.selected = row;
        }
    }

    /// Toggle the board filter to the selected card's mission: the mission
    /// itself when a mission card is selected, otherwise the one it belongs to.
    pub fn toggle_mission_filter(&mut self, ctx: &ActionContext) {
        let query = self.search_query.clone();
        let mission_id = if self.context_project(ctx).mission_filter.is_some() {
            None
        } else {
            let Some(mission) = self.selected_card_mission(ctx) else {
                self.set_warning("Card isn't in a mission");
                return;
            };
            Some(mission.id.clone())
        };
        let project = self.context_project_mut(ctx);
        project.mission_filter = mission_id;
        project.clamp_all_rows(&query);
    }

    /// Show the newest notes of the filtered mission, or else of the selected
    /// card's mission, in the scrollable popup.
    pub fn open_mission_notes(&mut self, ctx: &ActionContext) {
        let project = self.context_project(ctx);
        let filtered = project
            .mission_filter
            .as_deref()
            .and_then(|id| project.issues.iter().find(|issue| issue.id == id));
        let Some(mission) = filtered.or_else(|| self.selected_card_mission(ctx)) else {
            self.set_warning("Card isn't in a mission");
            return;
        };
        let title = format!("Notes: {}", mission.title);
        let notes = crate::ops::recent_mission_notes(
            &project.config.project_root,
            &mission.id,
            MISSION_NOTES_SHOWN,
        );
        match notes {
            Ok(notes) if notes.is_empty() => self.open_text_popup(
                title,
                "No notes yet. bork adds one when a card in this mission changes.".into(),
            ),
            Ok(notes) => {
                self.open_text_popup(title, notes.join("\n"));
                self.debug_inspector_cursor = Some(0);
            }
            Err(e) => self.set_warning(format!("Couldn't read the mission's notes: {e:#}")),
        }
    }

    /// Close the notes popup and move the board cursor to the card the
    /// selected note is about.
    pub fn open_card_from_note(&mut self, ctx: &ActionContext) {
        let line = self.debug_inspector_cursor.and_then(|cursor| {
            self.debug_inspector_json
                .as_deref()
                .and_then(|text| text.lines().nth(cursor))
        });
        let Some(card_id) = line.and_then(crate::mission_notes::note_card_id) else {
            return;
        };
        let card_id = card_id.to_string();
        self.close_debug_inspector();
        let query = self.search_query.clone();
        if !self.context_project_mut(ctx).select_issue(&card_id, &query) {
            self.set_warning(format!("{card_id} isn't on the board"));
        }
    }

    /// The selected card's mission: the card itself when it is a mission.
    fn selected_card_mission(&self, ctx: &ActionContext) -> Option<&Issue> {
        let project = self.context_project(ctx);
        let issue = project.selected_issue(&self.search_query)?;
        if issue.kind == IssueKind::Mission {
            return Some(issue);
        }
        crate::ops::mission_of(&project.issues, issue)
    }

    /// Open the picker on the active project's open missions, for the
    /// selected card or every marked one. Missions themselves can't join a
    /// mission, so they are left out of the targets.
    pub fn open_mission_picker(&mut self, ctx: &ActionContext) {
        let query = self.search_query.clone();
        let project = self.context_project(ctx);
        let Some(anchor) = project.selected_issue(&query) else {
            return;
        };
        if project.open_missions().next().is_none() {
            self.set_warning("No missions yet: create a card with kind Mission first");
            return;
        }
        let issue_ids: Vec<String> = project
            .target_issues(&query)
            .into_iter()
            .filter(|issue| !issue.kind.is_coordinator())
            .map(|issue| issue.id.clone())
            .collect();
        if issue_ids.is_empty() {
            self.set_warning("Orchestrators and missions can't join a mission");
            return;
        }
        self.link_picker = Some(LinkPickerState {
            anchor_id: anchor.id.clone(),
            search: String::new(),
            selected: 0,
            purpose: PickerPurpose::Mission { issue_ids },
        });
        self.input_mode = InputMode::LinkPicker;
    }
}

/// Collect notes about mission members on every board, then on a background
/// thread append them to each mission's notes file, rewrite changed cards
/// files and type the due nudges.
/// A nudge is skipped while someone is attached to the session (they may be
/// typing there); the notes stay in the file either way.
pub(crate) fn deliver_mission_notes(
    app: &mut crate::app::App,
    slots: &mut crate::automation::Slots,
) {
    let now = std::time::Instant::now();
    for project in &mut app.projects {
        project.collect_mission_notes();
        let due = project.take_due_mission_notes(now, slots);
        let cards = project.take_changed_mission_cards();
        if due == crate::mission_notes::DueNotes::default() && cards.is_empty() {
            continue;
        }
        let project_root = project.config.project_root.clone();
        let main_dir = project.config.main_dir();
        thread::spawn(move || {
            let mut failures = Vec::new();
            for (mission_id, cards) in &cards {
                if let Err(e) = crate::ops::write_mission_cards(&project_root, mission_id, cards) {
                    failures.push(format!("cards for mission {mission_id} not saved: {e:#}"));
                }
            }
            let pr_states = final_pr_states(&main_dir, &due.writes, &mut failures);
            for (mission_id, notes) in &due.writes {
                let notes: Vec<String> = notes
                    .iter()
                    .map(|note| {
                        note.resolved(note.pr_to_check.and_then(|n| pr_states.get(&n).copied()))
                    })
                    .collect();
                if let Err(e) = crate::ops::append_mission_notes(&project_root, mission_id, &notes)
                {
                    failures.push(format!("notes for mission {mission_id} not saved: {e:#}"));
                }
            }
            for nudge in &due.nudges {
                if crate::external::mux::session_attached(&nudge.session_name) {
                    continue;
                }
                let text = crate::mission_notes::nudge_text(&nudge.mission_id);
                if let Err(e) =
                    crate::ops::type_into_agent(&project_root, &nudge.session_name, &text)
                {
                    failures.push(format!("mission {} not nudged: {e:#}", nudge.mission_id));
                }
            }
            config::append_error_log(&project_root, &failures);
        });
    }
}

/// How the PRs that notes ask about ended, by number. Empty when no note asks
/// or GitHub can't be reached; the notes are then written without it.
pub(crate) fn final_pr_states(
    main_dir: &std::path::Path,
    writes: &[(String, Vec<crate::mission_notes::Note>)],
    failures: &mut Vec<String>,
) -> HashMap<u32, crate::types::PrState> {
    let numbers: Vec<u32> = writes
        .iter()
        .flat_map(|(_, notes)| notes.iter().filter_map(|note| note.pr_to_check))
        .collect();
    if numbers.is_empty() {
        return HashMap::new();
    }
    let mut prs = Vec::new();
    if let Err(e) = crate::external::github::fetch_missing_prs(main_dir, &numbers, &mut prs) {
        failures.push(format!("PR states for mission notes not fetched: {e}"));
    }
    prs.into_iter().map(|pr| (pr.number, pr.state)).collect()
}

pub(crate) fn run_mission_command(command: MissionCommand) -> anyhow::Result<()> {
    let project_root = config::find_project_root();

    match command {
        MissionCommand::Add {
            mission_id,
            issue_ids,
        } => {
            let mission_id = crate::ops::assign_mission(&project_root, &mission_id, &issue_ids)?;
            println!("Added {} to mission {}", issue_ids.join(", "), mission_id);
            Ok(())
        }
        MissionCommand::Remove { issue_id } => {
            let issue = crate::ops::leave_mission(&project_root, &issue_id)?;
            println!("Removed {} from its mission", issue.id);
            Ok(())
        }
        MissionCommand::Link { args, note } => {
            let (mission_id, url) = match args.as_slice() {
                [url] => (session_mission_id()?, url.as_str()),
                [mission_id, url] => (mission_id.clone(), url.as_str()),
                _ => anyhow::bail!("expected `[mission-id] <url>`"),
            };
            let path =
                crate::ops::add_mission_link(&project_root, &mission_id, url, note.as_deref())?;
            println!("Saved link to {}", path.display());
            Ok(())
        }
        MissionCommand::Show { mission_id } => {
            let mission_id = match mission_id {
                Some(id) => id,
                None => session_mission_id()?,
            };
            println!("{}", crate::ops::show_mission(&project_root, &mission_id)?);
            Ok(())
        }
        MissionCommand::Handoff { mission_id } => {
            let session_name = crate::ops::request_mission_handoff(&project_root, &mission_id)?;
            println!("Asked {session_name} to write a handoff. Restart it with `bork mission restart {mission_id}` once it replies HANDOFF READY.");
            Ok(())
        }
        MissionCommand::Restart { mission_id } => {
            let session_name = crate::ops::restart_mission(&project_root, &mission_id)?;
            println!("Restarted mission control in {session_name}");
            Ok(())
        }
        MissionCommand::Notes { mission_id, state } => {
            let on = state == "on";
            let mission_id = crate::ops::set_mission_notes(&project_root, &mission_id, on)?;
            println!("Notes to {mission_id}'s mission control are {state}");
            Ok(())
        }
    }
}

pub(crate) fn session_mission_id() -> anyhow::Result<String> {
    crate::session_issue_id().ok_or_else(|| {
        anyhow::anyhow!("no mission id given and BORK_ISSUE_ID is not set; pass the mission id")
    })
}

#[derive(Subcommand)]
pub(crate) enum MissionCommand {
    /// Add issues to a mission
    Add {
        /// Mission ID (e.g. bork-1)
        mission_id: String,

        /// Issue IDs to add (e.g. bork-3 bork-4)
        #[arg(required = true)]
        issue_ids: Vec<String>,
    },

    /// Take an issue out of its mission
    Remove {
        /// Issue ID (e.g. bork-3)
        issue_id: String,
    },

    /// Save a reference (Slack thread, doc, dashboard) to a mission's links.md
    Link {
        /// Optional mission ID (defaults to BORK_ISSUE_ID), then the link
        #[arg(num_args = 1..=2, value_names = ["MISSION_ID", "URL"], required = true)]
        args: Vec<String>,

        /// What the link is, on one line
        #[arg(long)]
        note: Option<String>,
    },

    /// Show a mission's scope, members and saved links
    Show {
        /// Mission ID (defaults to BORK_ISSUE_ID)
        mission_id: Option<String>,
    },

    /// Ask a running mission control to write a handoff into its plan
    Handoff {
        /// Mission ID (e.g. bork-1)
        mission_id: String,
    },

    /// Replace mission control with a fresh session that starts from its files
    Restart {
        /// Mission ID (e.g. bork-1)
        mission_id: String,
    },

    /// Turn the board's notes about member cards to mission control on or off
    Notes {
        /// Mission ID (e.g. bork-1)
        mission_id: String,

        /// on or off
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}
