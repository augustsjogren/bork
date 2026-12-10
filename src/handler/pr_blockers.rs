//! `b`: send each target card's agent what blocks its PRs. A card without a
//! running session is started first, and gets the prompt once its agent is up.

use super::*;
use crate::pr_blockers::blockers_prompt;
use std::time::{Duration, Instant};

/// How long a just-started agent gets to come up before `b` gives up on it.
const AGENT_START_TIMEOUT: Duration = Duration::from_secs(45);
const AGENT_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Polls in a row the agent pane must stay unchanged before it counts as
/// ready for input. Claude has no ready hook, so a settled screen stands in.
const SETTLED_POLLS: u32 = 4;

pub(super) fn fix_pr_blockers(
    app: &mut App,
    ctx: &ActionContext,
    ch: &ActionChannels<'_>,
) -> PostAction {
    let query = app.search_query.clone();
    let project = app.context_project(ctx);
    let mut skipped = Vec::new();
    let mut prompts = Vec::new();
    let mut to_start = Vec::new();

    for issue in project.target_issues(&query) {
        let blocked = project.pr_blockers(issue);
        if blocked.is_empty() {
            skipped.push(format!("{} has nothing blocking", issue.id));
            continue;
        }
        let session_name = issue.session_name(&project.config.project_name);
        let prompt = (
            issue.id.clone(),
            session_name.clone(),
            blockers_prompt(&blocked),
        );
        if project.is_session_alive(&session_name) {
            prompts.push(prompt);
        } else {
            to_start.push((issue.clone(), prompt));
        }
    }

    let to_start: Vec<_> = to_start
        .into_iter()
        .filter(|(issue, _)| app.launches_in_flight.insert(issue.id.clone()))
        .collect();

    if prompts.is_empty() && to_start.is_empty() {
        match skipped.as_slice() {
            [] => app.set_warning("No card selected"),
            _ => app.set_warning(skipped.join("; ")),
        }
        return PostAction::None;
    }

    let launches: Vec<(String, String)> = to_start
        .iter()
        .map(|(issue, _)| (issue.id.clone(), issue.popup_title()))
        .collect();
    let starting = launched_ids(&launches);
    app.context_project_mut(ctx)
        .reopen_started_from_done(&starting, &query);
    announce(app, &starting, &skipped);

    let config = app.context_project(ctx).config.clone();
    let project_root = config.project_root.clone();
    let tx = ch.action_tx.clone();
    for _ in 0..=to_start.len() {
        app.begin_busy();
    }
    thread::spawn(move || {
        let mut prompts = prompts;
        let mut problems = skipped;
        for (issue, prompt) in to_start {
            let issue_id = issue.id.clone();
            let launch = launch_and_report_with(issue, config.clone(), Default::default());
            let launched = launch.message_kind != MessageKind::Error;
            let _ = tx.send(launch);
            if !launched {
                problems.push(format!("{issue_id} could not be started"));
                continue;
            }
            match wait_for_agent(&prompt.1) {
                Ok(()) => prompts.push(prompt),
                Err(e) => problems.push(format!("{issue_id}: {e}")),
            }
        }
        let _ = tx.send(send_prompts(&project_root, prompts, problems));
    });

    if launches.is_empty() {
        return PostAction::None;
    }
    PostAction::Launch {
        launches,
        open_popup: false,
    }
}

fn announce(app: &mut App, starting: &[String], skipped: &[String]) {
    let mut parts = vec![match starting {
        [] => "Sending PR blockers".to_string(),
        [only] => format!("Starting {only} to send its PR blockers"),
        _ => format!("Starting {} to send their PR blockers", starting.join(", ")),
    }];
    parts.extend(skipped.iter().cloned());
    let message = parts.join("; ");
    if skipped.is_empty() {
        app.set_message(message);
    } else {
        app.set_warning(message);
    }
}

/// Block until the agent in `session_name` is running and its screen has
/// settled, so typed input reaches its prompt instead of a booting TUI.
fn wait_for_agent(session_name: &str) -> anyhow::Result<()> {
    use crate::external::mux;

    let pane = mux::agent_pane(session_name);
    let deadline = Instant::now() + AGENT_START_TIMEOUT;
    let mut last_screen = String::new();
    let mut unchanged = 0;
    while Instant::now() < deadline {
        thread::sleep(AGENT_POLL_INTERVAL);
        // `bork issue launch` runs setup in the pane before it execs the agent.
        let agent_running = mux::pane_current_command(&pane).is_some_and(|command| {
            !crate::external::process::is_shell(&command) && command != "bork"
        });
        if !agent_running {
            unchanged = 0;
            continue;
        }
        // A positive count: Rex has no "visible screen" meaning for 0.
        let screen = mux::capture_pane_history(&pane, 50);
        if !screen.is_empty() && screen == last_screen {
            unchanged += 1;
            if unchanged >= SETTLED_POLLS {
                return Ok(());
            }
        } else {
            unchanged = 0;
            last_screen = screen;
        }
    }
    anyhow::bail!(
        "the agent did not come up within {}s",
        AGENT_START_TIMEOUT.as_secs()
    )
}

pub(super) fn send_prompts(
    project_root: &Path,
    prompts: Vec<(String, String, String)>,
    mut problems: Vec<String>,
) -> ActionResult {
    let mut sent = Vec::new();
    for (issue_id, session_name, prompt) in prompts {
        match crate::missions::type_into_agent(project_root, &session_name, &prompt) {
            Ok(()) => sent.push(issue_id),
            Err(e) => problems.push(format!("{issue_id}: {e:#}")),
        }
    }

    let mut message = match sent.as_slice() {
        [] => String::new(),
        [only] => format!("Sent {only}'s agent its PR blockers"),
        _ => format!("Sent PR blockers to {}", sent.join(", ")),
    };
    if !problems.is_empty() {
        if !message.is_empty() {
            message.push_str("; ");
        }
        message.push_str(&problems.join("; "));
    }
    let message_kind = if problems.is_empty() {
        MessageKind::Info
    } else {
        MessageKind::Warning
    };
    ActionResult {
        message,
        message_kind,
        ..Default::default()
    }
}
