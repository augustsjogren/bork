//! Enter on a fresh review card: provision a worktree on the PR branch and launch.

use super::*;

/// Whether a fresh launch of `issue` reviews someone else's code: an imported
/// review request or stack review that has not run yet.
pub(super) fn is_fresh_review(issue: &Issue) -> bool {
    issue.is_review_import() && issue.current_session_id().is_none()
}

/// The branch a review card's worktree checks out: its PR's head, or the top
/// open member of its stack, which carries every member's changes.
pub(super) fn review_branch(project: &Project, issue: &Issue) -> Option<String> {
    let Some(number) = issue
        .github_stack
        .filter(|_| issue.stack_review_import.is_some())
    else {
        return branch_for_issue(project, issue);
    };
    let stack = project
        .live
        .github_stacks
        .iter()
        .find(|stack| stack.number == number)?;
    stack
        .pull_requests
        .iter()
        .rev()
        .find(|pr| pr.state == PrState::Open)
        .map(|pr| pr.head_branch.clone())
}

/// Launch a review card's agent in a worktree on the reviewed branch, without
/// the setup script. Pressing `R` afterwards opens tuicr in the same worktree,
/// where the agent's draft comments land.
pub(super) fn start_review_session(
    app: &mut App,
    ctx: &ActionContext,
    ch: &ActionChannels<'_>,
    issue: Issue,
    open_popup: bool,
) -> PostAction {
    let project = app.context_project(ctx);
    let branch = review_branch(project, &issue);
    if issue.worktree.is_none() && branch.is_none() {
        app.set_warning("The PR's branch hasn't loaded yet, try again in a moment");
        return PostAction::None;
    }
    let config = project.config.clone();
    let project_id = ctx.project_id.clone();
    let issue_id = issue.id.clone();
    let popup_title = issue.popup_title();

    if !app.launches_in_flight.insert(issue_id.clone()) {
        app.set_message("Session launch already in progress");
        return PostAction::None;
    }
    if issue.worktree.is_none() {
        app.context_project_mut(ctx)
            .worktrees_in_flight
            .insert(issue_id.clone());
    }
    app.begin_busy();
    app.set_message(format!("Starting a review of {issue_id}..."));

    let tx = ch.action_tx.clone();
    let panic_issue_id = issue_id.clone();
    let provisioned = Some((project_id.clone(), issue_id.clone()));
    thread::spawn(move || {
        // A panic must still deliver a result, or the in-flight guard leaks.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            provision_and_launch_review(issue, config, branch, project_id)
        }))
        .unwrap_or_else(|_| ActionResult {
            message: "Launch failed unexpectedly (internal panic)".to_string(),
            message_kind: MessageKind::Error,
            launched_issue_id: Some(panic_issue_id),
            ..Default::default()
        });
        let _ = tx.send(ActionResult {
            worktree_provisioned: provisioned,
            ..result
        });
    });

    PostAction::Launch {
        launches: vec![(issue_id, popup_title)],
        open_popup,
    }
}

/// Background half of `start_review_session`: give the card the same cheap,
/// untargeted worktree `R` would, then launch the agent there without the
/// setup script.
pub(super) fn provision_and_launch_review(
    mut issue: Issue,
    config: AppConfig,
    branch: Option<String>,
    project_id: ProjectId,
) -> ActionResult {
    let mut worktree_attached = None;
    if issue.worktree.is_none() {
        let slug = crate::worktree::slugify_title(&issue.title);
        let created = crate::worktree::create_worktree_with_branch(
            &config,
            &issue.id,
            Some(&slug),
            None,
            None,
            branch.as_deref(),
        );
        let created = match created {
            Ok(created) => created,
            Err(e) => {
                return ActionResult {
                    message: format!("Failed to provision a worktree for review: {e:#}"),
                    message_kind: MessageKind::Error,
                    launched_issue_id: Some(issue.id),
                    ..Default::default()
                };
            }
        };
        issue.attach_worktree(created.worktree_dir.clone());
        worktree_attached = Some((project_id, issue.id.clone(), created.worktree_dir));
    }

    let options = agent::LaunchOptions {
        skip_setup: true,
        ..Default::default()
    };
    ActionResult {
        worktree_attached,
        ..launch_and_report_with(issue, config, options)
    }
}
