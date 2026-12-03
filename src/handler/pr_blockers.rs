//! `b`: send each target card's agent what blocks its PRs.

use super::*;
use crate::pr_blockers::blockers_prompt;

pub(super) fn fix_pr_blockers(
    app: &mut App,
    ctx: &ActionContext,
    ch: &ActionChannels<'_>,
) -> PostAction {
    let query = app.search_query.clone();
    let project = app.context_project(ctx);
    let mut skipped = Vec::new();
    let mut prompts = Vec::new();

    for issue in project.target_issues(&query) {
        let blocked = project.pr_blockers(issue);
        if blocked.is_empty() {
            skipped.push(format!("{} has nothing blocking", issue.id));
            continue;
        }
        let session_name = issue.session_name(&project.config.project_name);
        if !project.is_session_alive(&session_name) {
            skipped.push(format!("{} has no session; start it first", issue.id));
            continue;
        }
        prompts.push((issue.id.clone(), session_name, blockers_prompt(&blocked)));
    }

    if prompts.is_empty() {
        match skipped.as_slice() {
            [] => app.set_warning("No card selected"),
            _ => app.set_warning(skipped.join("; ")),
        }
        return PostAction::None;
    }

    let project_root = project.config.project_root.clone();
    let tx = ch.action_tx.clone();
    app.begin_busy();
    thread::spawn(move || {
        let _ = tx.send(send_prompts(&project_root, prompts, skipped));
    });
    PostAction::None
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
