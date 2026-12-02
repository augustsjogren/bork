//! Tests for fork behaviour that lives inside upstream modules.

use super::*;

#[test]
fn a_force_clear_offer_asks_before_discarding_anything() {
    let mut app = app_with_issues();
    let project_id = app.project().id();

    queue_force_clear(
        &mut app,
        vec![(
            project_id,
            "bork-1".into(),
            ForceRequired::Uncommitted("fatal: dirty".into()),
        )],
    );
    assert!(show_queued_force_archive(&mut app));

    assert_eq!(
        app.confirm_message.as_deref(),
        Some("bork-1's worktree has uncommitted changes. Clear anyway and discard them? (y/n)")
    );
    match &app.pending_confirm {
        Some(ConfirmAction::ClearDoneColumn {
            issue_ids,
            force: true,
            ..
        }) => assert_eq!(issue_ids, &["bork-1"]),
        _ => panic!("expected a forced ClearDoneColumn"),
    }
}

#[test]
fn a_forced_clear_removes_the_worktree_and_deletes_the_card() {
    let (root, config) = project_with_dirty_worktree();
    let project_id = root.path().to_path_buf();
    let mut issue = Issue::new("bork-1", "Dirty", Column::Done, config.agent_kind);
    issue.worktree = Some("bork-1-slug".into());

    let result = clear_done_card(&config, &project_id, &issue, true);

    assert_eq!(
        result.issues_to_delete,
        vec![(project_id, "bork-1".to_string())]
    );
    assert!(result.issues_to_archive.is_empty());
    assert_eq!(result.message, "Cleared bork-1");
    assert!(!root.path().join("bork-1-slug").exists());
}

#[test]
fn a_merged_pr_stays_in_its_stack_group() {
    let mut app = app_with_issues();
    link_prs(&mut app, &[20, 11, 12]);
    let mut merged = stacked_pr(11);
    merged.state = crate::types::PrState::Merged;
    app.project_mut().live.github_stacks = vec![crate::types::GithubStack {
        number: 5,
        url: String::new(),
        base_ref: "main".to_string(),
        open: true,
        pull_requests: vec![merged, stacked_pr(12)],
    }];
    app.project_mut()
        .live
        .pr_statuses_by_number
        .insert(11, test_pr_status(11, crate::types::PrState::Merged));
    let issue = app.project().issues[0].clone();

    let order: Vec<u32> = app
        .project()
        .linked_pr_members(&issue)
        .iter()
        .map(|member| member.number)
        .collect();

    assert_eq!(order, vec![11, 12, 20]);
}

#[test]
fn a_second_review_while_its_worktree_is_provisioning_waits() {
    let mut app = app_with_issues();
    app.project_mut().tuicr_available = true;
    act(&mut app, Action::OpenReview);
    act(&mut app, Action::OpenReview);
    let (msg, _) = app.message.as_ref().unwrap();
    assert!(
        msg.starts_with("Still provisioning"),
        "expected a wait message, got: {msg}"
    );
    assert_eq!(app.busy_count, 1);
}

fn app_with_attached_worktree() -> App {
    let mut app = test_app();
    // Todo, so the default column-0 selection lands on it.
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.attach_worktree("wt-1".into());
    app.project_mut().issues = vec![issue];
    app.project_mut()
        .live
        .worktree_branches
        .insert("wt-1".into(), "branch-1".into());
    app
}

#[test]
fn bulk_delete_counts_the_worktrees_it_removes() {
    let mut app = app_with_issues();
    app.project_mut().issues[0].attach_worktree("bork-1-fix".into());
    app.project_mut().marked_issues.insert("bork-1".into());
    app.project_mut().marked_issues.insert("bork-2".into());

    act(&mut app, Action::DeleteIssue);

    let message = app.confirm_message.as_deref().expect("confirm open");
    assert!(message.contains("removes 1 worktree"), "got: {message}");
    assert!(matches!(
        app.pending_confirm,
        Some(ConfirmAction::DeleteIssue {
            remove_worktrees: true,
            ..
        })
    ));
}

#[test]
fn clear_done_column_confirm_no_cancels() {
    let mut app = app_with_issues();
    app.project_mut().issues[0].column = Column::Done;
    act(&mut app, Action::ClearDoneColumn);
    act(&mut app, Action::ConfirmNo);
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(app.project().issues.len(), 3);
}

#[test]
fn clear_done_column_confirm_waits_for_teardown_before_removing_issues() {
    let mut app = app_with_issues();
    app.project_mut().issues[0].column = Column::Done;
    app.project_mut().issues[1].column = Column::Done;
    let project_id = app.project().id();

    act(&mut app, Action::ClearDoneColumn);
    assert_eq!(app.input_mode, InputMode::Confirm);
    act(&mut app, Action::ConfirmYes);
    assert_eq!(app.input_mode, InputMode::Normal);
    // Nothing removed yet: the spawned thread hasn't reported back.
    assert_eq!(app.project().issues.len(), 3);

    assert!(delete_issue_from_app(&mut app, &project_id, "bork-1").is_some());
    assert!(delete_issue_from_app(&mut app, &project_id, "bork-2").is_some());
    assert_eq!(app.project().issues.len(), 1);
    assert_eq!(app.project().issues[0].id, "bork-3");
    assert!(app.project().state_dirty);
}

#[test]
fn clear_done_column_includes_cards_that_still_hold_a_worktree() {
    let mut app = app_with_issues();
    app.project_mut().issues[0].column = Column::Done;
    app.project_mut().issues[1].column = Column::Done;
    app.project_mut().issues[1].worktree = Some("bork-2-slug".into());

    act(&mut app, Action::ClearDoneColumn);

    assert_eq!(app.input_mode, InputMode::Confirm);
    match app.pending_confirm.as_ref().unwrap() {
        ConfirmAction::ClearDoneColumn {
            issue_ids, force, ..
        } => {
            assert_eq!(issue_ids, &["bork-1", "bork-2"]);
            assert!(!force);
        }
        _ => panic!("expected ClearDoneColumn"),
    }
    assert_eq!(
        app.confirm_message.as_deref(),
        Some("Clear 2 Done cards? (removes 1 worktree) (y/n)")
    );
}

#[test]
fn clear_done_column_skips_cards_whose_pr_is_still_open() {
    let mut app = app_with_issues();
    for (idx, number) in [(0, 41), (1, 42)] {
        let issue = &mut app.project_mut().issues[idx];
        issue.column = Column::Done;
        issue.github_pr_links.push(LinkedGithubPr {
            number,
            imported: true,
            import_source: Some(PrImportSource::ReviewRequested),
        });
    }
    let live = &mut app.project_mut().live;
    live.review_requested_prs = vec![test_pr_status(41, crate::types::PrState::Open)];
    live.pr_statuses_by_number
        .insert(42, test_pr_status(42, crate::types::PrState::Merged));

    act(&mut app, Action::ClearDoneColumn);

    assert_eq!(app.input_mode, InputMode::Confirm);
    match app.pending_confirm.as_ref().unwrap() {
        ConfirmAction::ClearDoneColumn { issue_ids, .. } => {
            assert_eq!(issue_ids, &["bork-2"]);
        }
        _ => panic!("expected ClearDoneColumn"),
    }
    let message = app.confirm_message.as_deref().expect("confirm open");
    assert!(message.contains("1 with an open PR"), "got: {message}");
}

#[test]
fn clear_done_column_with_no_done_cards_warns_without_confirm() {
    let mut app = app_with_issues();
    act(&mut app, Action::ClearDoneColumn);
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.message.is_some());
}

#[test]
fn clearing_a_done_card_with_a_dirty_worktree_offers_to_force_it() {
    let (root, config) = project_with_dirty_worktree();
    let project_id = root.path().to_path_buf();
    let mut issue = Issue::new("bork-1", "Dirty", Column::Done, config.agent_kind);
    issue.worktree = Some("bork-1-slug".into());

    let result = clear_done_card(&config, &project_id, &issue, false);

    assert!(result.issues_to_delete.is_empty());
    assert!(result.force_archive_offers.is_empty());
    assert_eq!(result.force_clear_offers.len(), 1);
    assert!(root.path().join("bork-1-slug").exists());
}

#[test]
fn delete_with_a_worktree_removes_it_too() {
    let mut app = app_with_issues();
    app.project_mut().issues[0].attach_worktree("bork-1-fix".into());

    act(&mut app, Action::DeleteIssue);

    let message = app.confirm_message.as_deref().expect("confirm open");
    assert!(
        message.contains("removes worktree 'bork-1-fix'"),
        "got: {message}"
    );
    assert!(matches!(
        app.pending_confirm,
        Some(ConfirmAction::DeleteIssue {
            remove_worktrees: true,
            ..
        })
    ));
}

#[test]
fn delete_without_a_worktree_stays_a_plain_delete() {
    let mut app = app_with_issues();

    act(&mut app, Action::DeleteIssue);

    let message = app.confirm_message.as_deref().expect("confirm open");
    assert!(!message.contains("worktree"), "got: {message}");
    assert!(matches!(
        app.pending_confirm,
        Some(ConfirmAction::DeleteIssue {
            remove_worktrees: false,
            ..
        })
    ));
}

#[test]
fn detach_allows_a_clean_idle_worktree() {
    let mut app = app_with_attached_worktree();
    app.project_mut().live.worktree_statuses.insert(
        "wt-1".into(),
        crate::types::WorktreeStatus {
            staged: 0,
            unstaged: 0,
        },
    );

    assert_eq!(detach_refusal(app.project(), "wt-1"), None);
}

#[test]
fn detach_key_asks_for_confirmation_instead_of_removing() {
    let mut app = app_with_attached_worktree();
    app.project_mut().live.worktree_statuses.insert(
        "wt-1".into(),
        crate::types::WorktreeStatus {
            staged: 0,
            unstaged: 0,
        },
    );
    let ctx = app.action_context();
    let (tx, rx) = mpsc::channel();
    let channels = ActionChannels {
        action_tx: &tx,
        ..test_channels()
    };

    handle_normal(&mut app, Action::DetachWorktree, &ctx, &channels);

    assert_eq!(app.input_mode, InputMode::Confirm);
    assert!(
        app.confirm_message
            .as_deref()
            .is_some_and(|m| m.contains("wt-1")),
        "prompt should name the worktree, got: {:?}",
        app.confirm_message
    );
    // Nothing may be dispatched before the user answers.
    assert!(rx.try_recv().is_err());
    assert_eq!(app.project().issues[0].worktree.as_deref(), Some("wt-1"));
}

#[test]
fn detach_key_warns_when_no_worktree_is_attached() {
    let mut app = test_app();
    app.project_mut().issues = vec![test_issue("bork-1", Column::Todo)];
    let ctx = app.action_context();

    handle_normal(&mut app, Action::DetachWorktree, &ctx, &test_channels());

    assert_eq!(app.input_mode, InputMode::Normal);
}

#[test]
fn detach_refuses_a_dirty_worktree() {
    let mut app = app_with_attached_worktree();
    app.project_mut().live.worktree_statuses.insert(
        "wt-1".into(),
        crate::types::WorktreeStatus {
            staged: 0,
            unstaged: 2,
        },
    );

    let refusal = detach_refusal(app.project(), "wt-1").expect("dirty must refuse");

    assert!(refusal.contains("uncommitted changes"), "got: {refusal}");
}

#[test]
fn detach_refuses_while_a_session_is_alive() {
    let mut app = app_with_attached_worktree();
    app.project_mut().live.worktree_statuses.insert(
        "wt-1".into(),
        crate::types::WorktreeStatus {
            staged: 0,
            unstaged: 0,
        },
    );
    let session = app.project().issues[0].session_name("bork");
    app.project_mut().live.active_sessions.insert(session);

    let refusal = detach_refusal(app.project(), "wt-1").expect("live session must refuse");

    assert!(refusal.contains("still running"), "got: {refusal}");
}

#[test]
fn linear_picker_cycle_filter_wraps_around_and_resets_selection() {
    let mut app = test_app();
    app.project_mut().linear_available = true;
    app.project_mut().live.linear_issues = vec![test_linear_issue("uuid-1", "TEST-1", "Mine")];
    app.project_mut().live.linear_unassigned_issues =
        vec![test_linear_issue("uuid-2", "TEST-2", "Up for grabs")];

    let ctx = app.action_context();
    app.open_linear_picker(&ctx);
    app.linear_picker.as_mut().unwrap().selected = 1;

    handle_action(
        &mut app,
        Action::LinearPickerCycleFilter,
        &ctx,
        &test_channels(),
    );
    assert_eq!(
        app.linear_picker.as_ref().unwrap().linear_filter,
        crate::app::LinearIssueFilter::Mine
    );
    assert_eq!(app.linear_picker.as_ref().unwrap().selected, 0);

    handle_action(
        &mut app,
        Action::LinearPickerCycleFilter,
        &ctx,
        &test_channels(),
    );
    assert_eq!(
        app.linear_picker.as_ref().unwrap().linear_filter,
        crate::app::LinearIssueFilter::Unassigned
    );

    handle_action(
        &mut app,
        Action::LinearPickerCycleFilter,
        &ctx,
        &test_channels(),
    );
    assert_eq!(
        app.linear_picker.as_ref().unwrap().linear_filter,
        crate::app::LinearIssueFilter::All
    );
}

fn link_prs(app: &mut App, numbers: &[u32]) {
    app.project_mut().issues[0].github_pr_links = numbers
        .iter()
        .map(|&number| LinkedGithubPr {
            number,
            imported: false,
            import_source: None,
        })
        .collect();
}

#[test]
fn linked_prs_are_grouped_by_stack_in_stack_order() {
    let mut app = app_with_issues();
    link_prs(&mut app, &[20, 12, 11]);
    app.project_mut().live.github_stacks = vec![crate::types::GithubStack {
        number: 5,
        url: String::new(),
        base_ref: "main".to_string(),
        open: true,
        pull_requests: vec![stacked_pr(10), stacked_pr(11), stacked_pr(12)],
    }];
    let issue = app.project().issues[0].clone();

    let rows: Vec<_> = app
        .project()
        .linked_pr_members(&issue)
        .iter()
        .map(|member| {
            let position = app.project().pr_stack_position(member.number);
            (
                member.number,
                position.map(|p| (p.stack, p.position, p.size)),
            )
        })
        .collect();

    assert_eq!(
        rows,
        vec![(11, Some((5, 2, 3))), (12, Some((5, 3, 3))), (20, None)]
    );
}

pub(super) fn mark(app: &mut App, ids: &[&str]) {
    for id in ids {
        app.project_mut().marked_issues.insert(id.to_string());
    }
}

#[test]
fn open_pr_on_a_card_with_several_prs_opens_the_details_popup() {
    let mut app = app_with_issues();
    link_prs(&mut app, &[11, 12]);

    act(&mut app, Action::OpenPR);

    assert_eq!(app.input_mode, InputMode::StackDetails);
    assert_eq!(app.stack_details.as_ref().unwrap().issue_id, "bork-1");
}

#[test]
fn open_review_with_no_worktree_provisions_instead_of_warning() {
    let mut app = app_with_issues();
    app.project_mut().tuicr_available = true;
    act(&mut app, Action::OpenReview);
    let (msg, _) = app.message.as_ref().unwrap();
    assert!(
        msg.contains("Provisioning"),
        "expected a provisioning message, got: {msg}"
    );
    assert_eq!(app.busy_count, 1);
}

#[test]
fn open_review_without_tuicr_does_nothing() {
    let mut app = app_with_issues();
    let post = act(&mut app, Action::OpenReview);
    assert!(matches!(post, PostAction::None));
    assert!(app.message.is_none());
}

#[test]
fn queued_archives_are_offered_before_queued_clears() {
    let mut app = app_with_issues();
    let project_id = app.project().id();
    let dirty = |id: &str| {
        (
            project_id.clone(),
            id.to_string(),
            ForceRequired::Uncommitted("fatal: dirty".into()),
        )
    };
    queue_force_clear(&mut app, vec![dirty("bork-2")]);
    queue_force_archive(&mut app, vec![dirty("bork-1")]);

    assert!(show_queued_force_archive(&mut app));
    assert!(matches!(
        &app.pending_confirm,
        Some(ConfirmAction::ArchiveIssue { issue_ids, .. }) if issue_ids == &["bork-1"]
    ));

    app.cancel_confirm();
    assert!(show_queued_force_archive(&mut app));
    assert!(matches!(
        &app.pending_confirm,
        Some(ConfirmAction::ClearDoneColumn { issue_ids, .. }) if issue_ids == &["bork-2"]
    ));
}

fn review_requested_card(app: &mut App) {
    app.project_mut().issues.truncate(1);
    let issue = &mut app.project_mut().issues[0];
    issue.github_pr_links.push(LinkedGithubPr {
        number: 7,
        imported: true,
        import_source: Some(PrImportSource::ReviewRequested),
    });
    issue.prompt = Some("Review this PR: #7".to_string());
}

#[test]
fn selected_card_draws_a_thick_border() {
    let app = stack_test_app(2);
    let issue = test_issue("bork-1", Column::Todo);
    let rows = card_rows(&app, &issue, 40, crate::app::CardSize::Full);
    assert!(rows[0].starts_with('┏'), "{}", rows[0]);
    assert!(
        rows[rows.len() - 1].starts_with('┗'),
        "{}",
        rows[rows.len() - 1]
    );
}

#[test]
fn stack_toggle_after_the_list_shrinks_picks_the_last_row() {
    let mut app = app_with_issues();
    link_prs(&mut app, &[11, 12, 13]);
    act(&mut app, Action::OpenPR);
    act(&mut app, Action::StackDown);
    act(&mut app, Action::StackDown);
    link_prs(&mut app, &[11, 12]);

    act(&mut app, Action::StackToggle);

    assert_eq!(app.stack_details.as_ref().unwrap().checked, vec![12]);
}

#[test]
fn stack_toggle_picks_and_unpicks_the_highlighted_pr() {
    let mut app = app_with_issues();
    link_prs(&mut app, &[11, 12, 13]);
    act(&mut app, Action::OpenPR);

    act(&mut app, Action::StackDown);
    act(&mut app, Action::StackToggle);
    act(&mut app, Action::StackDown);
    act(&mut app, Action::StackToggle);
    act(&mut app, Action::StackToggle);

    assert_eq!(app.stack_details.as_ref().unwrap().checked, vec![12]);
}

fn stacked_pr(number: u32) -> crate::types::GithubStackPullRequest {
    crate::types::GithubStackPullRequest {
        number,
        state: PrState::Open,
        is_draft: false,
        head_branch: String::new(),
    }
}

#[test]
fn starting_a_review_before_its_pr_loads_warns_instead_of_launching_in_main() {
    let mut app = app_with_issues();
    review_requested_card(&mut app);

    let post = act(&mut app, Action::OpenSession);

    assert!(matches!(post, PostAction::None));
    assert_eq!(
        app.message,
        Some((
            "The PR's branch hasn't loaded yet, try again in a moment".to_string(),
            MessageKind::Warning
        ))
    );
    assert!(app.launches_in_flight.is_empty());
}

#[test]
fn starting_a_review_provisions_a_worktree_on_the_prs_branch() {
    let mut app = app_with_issues();
    review_requested_card(&mut app);
    app.project_mut()
        .live
        .pr_statuses_by_number
        .insert(7, test_pr_status(7, PrState::Open));

    let post = act(&mut app, Action::OpenSession);

    assert!(matches!(
        post,
        PostAction::Launch {
            open_popup: true,
            ..
        }
    ));
    assert_eq!(
        app.message.as_ref().unwrap().0,
        "Starting a review of bork-1..."
    );
    assert_eq!(app.busy_count, 1);
}

fn test_pr_status(number: u32, state: crate::types::PrState) -> crate::types::PrStatus {
    crate::types::PrStatus {
        number,
        title: format!("PR #{number}"),
        url: format!("https://github.com/test/repo/pull/{number}"),
        author: "someone".to_string(),
        state,
        head_branch: format!("feature-{number}"),
        ..Default::default()
    }
}
