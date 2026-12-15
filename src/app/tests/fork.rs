//! Tests for fork behaviour that lives inside upstream modules.

use super::*;

#[test]
fn a_finished_review_requested_again_asks_for_re_review() {
    let mut app = test_app(vec![issue_linked_to_pr(
        "bork-1",
        7,
        Some(PrImportSource::ReviewRequested),
    )]);
    app.project_mut().issues[0].column = Column::Done;
    let mut pr = test_pr(7, "feature");
    pr.requested_reviewers = vec!["testuser".into()];
    app.project_mut().live.github_user = Some("testuser".into());
    app.project_mut().live.review_requested_prs = vec![pr];
    app.project_mut().live.reviewed_prs = vec![7];

    assert_eq!(attention_of(&app), Some(Attention::ReReview));
}

#[test]
fn a_finished_review_without_a_live_request_stays_quiet() {
    // The `involves:` search keeps a PR in review_requested_prs once
    // reviewed, so set membership alone must never read as a re-request.
    let mut app = test_app(vec![issue_linked_to_pr(
        "bork-1",
        7,
        Some(PrImportSource::ReviewRequested),
    )]);
    app.project_mut().issues[0].column = Column::Done;
    app.project_mut().live.github_user = Some("testuser".into());
    app.project_mut().live.review_requested_prs = vec![test_pr(7, "feature")];

    assert_eq!(attention_of(&app), None);
}

#[test]
fn a_live_request_on_an_unfinished_review_is_ordinary_workload() {
    let mut app = test_app(vec![issue_linked_to_pr(
        "bork-1",
        7,
        Some(PrImportSource::ReviewRequested),
    )]);
    let mut pr = test_pr(7, "feature");
    pr.requested_reviewers = vec!["testuser".into()];
    app.project_mut().live.github_user = Some("testuser".into());
    app.project_mut().live.review_requested_prs = vec![pr];

    assert_eq!(attention_of(&app), None);
}

#[test]
fn a_pr_on_a_branch_named_after_the_cards_linear_ticket_is_adopted() {
    let mut issue = test_issue("bork-7", Column::InProgress);
    issue
        .linear_links
        .push(crate::types::LinkedLinear::from_identifier(
            "ENG-55".to_string(),
        ));
    let mut app = test_app(vec![issue]);
    app.project_mut().live.user_prs = vec![test_pr(42425, "eng-55/parse-errors")];
    app.project_mut().live.pr_poll_done = true;

    app.project_mut().sync_prs_as_issues();

    assert_eq!(app.project().issues.len(), 1, "adopt, never duplicate");
    assert!(app.project().issues[0].has_pr_number(42425));
}

#[test]
fn a_pr_on_a_cards_branch_is_adopted_not_skipped() {
    // The card has no worktree, so branch matching can never find the PR;
    // the id prefix in the head branch is the only tie, and dropping it
    // would leave the card blank forever.
    let mut app = test_app(vec![test_issue("eng-3391", Column::InProgress)]);
    let mut pr = test_pr(42424, "eng-3391-parse-errors");
    pr.is_draft = true;
    app.project_mut().live.user_prs = vec![pr];
    app.project_mut().live.pr_poll_done = true;

    let (changed, _) = app.project_mut().sync_prs_as_issues();

    assert!(changed);
    assert_eq!(app.project().issues.len(), 1, "adopt, never duplicate");
    assert!(app.project().issues[0].has_pr_number(42424));
}

#[test]
fn a_re_review_card_keeps_its_session_past_the_ttl() {
    let mut issue = issue_linked_to_pr("bork-1", 7, Some(PrImportSource::ReviewRequested));
    issue.column = Column::Done;
    issue.done_at = Some(1000);

    let mut app = test_app(vec![issue]);
    app.project_mut().config.done_session_ttl = 300;
    app.project_mut()
        .live
        .active_sessions
        .insert("bork-bork-1".to_string());
    let mut pr = test_pr(7, "feature");
    pr.requested_reviewers = vec!["testuser".into()];
    app.project_mut().live.github_user = Some("testuser".into());
    app.project_mut().live.review_requested_prs = vec![pr];
    app.project_mut().live.reviewed_prs = vec![7];

    assert_eq!(
        app.project().issues_needing_session_cleanup(1600),
        Vec::<usize>::new()
    );
}

#[test]
fn adoption_never_steals_a_claimed_pr() {
    let mut claimed = test_issue("bork-9", Column::InProgress);
    claimed.github_pr_links.push(LinkedGithubPr {
        number: 42424,
        imported: false,
        import_source: None,
    });
    let mut app = test_app(vec![claimed, test_issue("eng-3391", Column::InProgress)]);
    app.project_mut().live.user_prs = vec![test_pr(42424, "eng-3391-parse-errors")];
    app.project_mut().live.pr_poll_done = true;

    app.project_mut().sync_prs_as_issues();

    assert!(!app.project().issues[1].has_pr_number(42424));
}

#[test]
fn an_agent_still_reviewing_is_not_ready() {
    let app = review_card_with_drafts(3, Some(AgentStatus::Busy));
    assert_eq!(attention_of(&app), None);
}

#[test]
fn an_idle_agent_with_drafts_hands_the_review_to_you() {
    let app = review_card_with_drafts(3, Some(AgentStatus::Idle));
    assert_eq!(attention_of(&app), Some(Attention::ReviewReady));
}

#[test]
fn an_imported_pr_carries_the_ticket_its_title_names() {
    let mut app = test_app(vec![]);
    let mut pr = test_pr(1, "cursor/tokenize-6493");
    pr.title = "[ENG-4140] feat(parser): tokenize".into();
    app.project_mut().live.user_prs = vec![pr];
    app.project_mut().live.pr_poll_done = true;

    app.project_mut().sync_prs_as_issues();

    assert_eq!(
        app.project().issues[0].linear_identifiers(),
        vec!["ENG-4140"]
    );
    assert!(!app.project().issues[0].is_any_linear_imported());
    assert!(app.project().issues[0].is_untouched_pr_import());
}

#[test]
fn apply_git_poll_tracks_base_sync_changes() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[], &[]));
    assert_eq!(live.base_sync, None);

    let mut result = poll(&[], &[]);
    result.base = Some(crate::external::git::BaseSync {
        branch: "main".to_string(),
        behind: 3,
    });
    assert!(apply_git_poll(&mut live, result));
    assert_eq!(live.base_sync.as_ref().map(|b| b.behind), Some(3));

    // An unchanged base must not report a change on its own.
    let mut result = poll(&[], &[]);
    result.base = Some(crate::external::git::BaseSync {
        branch: "main".to_string(),
        behind: 3,
    });
    assert!(!apply_git_poll(&mut live, result));
}

#[test]
fn changed_status_reports_a_change() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[("a", DIRTY)], &["a"]));

    assert!(apply_git_poll(&mut live, poll(&[("a", CLEAN)], &["a"])));
}

const CLEAN: WorktreeStatus = WorktreeStatus {
    staged: 0,
    unstaged: 0,
    untracked: 0,
};

pub(super) const DAY: u64 = 86_400;

#[test]
fn dialog_claude_model_cycles_and_wraps_through_default() {
    let mut d = claude_dialog();
    assert_eq!(d.model, None);
    d.focused_field = 3; // Model field (Kind, Agent, Mode, Model)
    d.push_char('l');
    assert_eq!(d.model.as_deref(), Some("haiku"));
    d.push_char('l');
    assert_eq!(d.model.as_deref(), Some("sonnet"));
    d.push_char('h');
    assert_eq!(d.model.as_deref(), Some("haiku"));
    d.push_char('h');
    assert_eq!(d.model, None);
}

#[test]
fn dialog_kind_space_cycles_four_kinds() {
    let mut d = opencode_dialog();
    d.focused_field = 0; // Kind field
    d.push_char(' ');
    assert_eq!(d.kind, IssueKind::Orchestrator);
    d.push_char(' ');
    assert_eq!(d.kind, IssueKind::Mission);
    d.push_char(' ');
    assert_eq!(d.kind, IssueKind::NonAgentic);
    d.push_char(' ');
    assert_eq!(d.kind, IssueKind::Agentic);
}

#[test]
fn dialog_opencode_hides_model_field() {
    let d = opencode_dialog();
    assert!(!d.ordered_fields().contains(&DialogField::Model));
}

#[test]
fn dialog_switching_agent_resets_model() {
    let mut d = claude_dialog();
    d.focused_field = 3; // Model field
    d.push_char('l');
    assert_eq!(d.model.as_deref(), Some("haiku"));
    d.focused_field = 1; // Agent field
    d.push_char('l'); // cycle off Claude
    assert_eq!(d.model, None);
}

const DIRTY: WorktreeStatus = WorktreeStatus {
    staged: 1,
    unstaged: 0,
    untracked: 0,
};

pub(super) fn done_card(id: &str, done_at: u64) -> Issue {
    let mut issue = test_issue(id, Column::Done);
    issue.done_at = Some(done_at);
    issue
}

fn draft_pr(number: u32, branch: &str) -> PrStatus {
    PrStatus {
        is_draft: true,
        ..test_pr(number, branch)
    }
}

#[test]
fn drafts_in_a_tuicr_only_session_are_not_an_agent_handoff() {
    // `R` opens tuicr without an agent: no status hook ever reports.
    let app = review_card_with_drafts(3, None);
    assert_eq!(attention_of(&app), None);
}

#[test]
fn filtered_linear_issues_respects_the_picker_filter() {
    let mut app = test_app(vec![]);
    app.project_mut().live.linear_issues = vec![test_linear_issue("uuid-1", "ENG-1", "Mine")];
    app.project_mut().live.linear_unassigned_issues =
        vec![test_linear_issue("uuid-2", "ENG-2", "Up for grabs")];
    let ctx = app.action_context();
    app.open_linear_picker(&ctx);

    assert_eq!(app.filtered_linear_issues().len(), 2);

    app.linear_picker.as_mut().unwrap().linear_filter = LinearIssueFilter::Mine;
    let mine = app.filtered_linear_issues();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].identifier, "ENG-1");

    app.linear_picker.as_mut().unwrap().linear_filter = LinearIssueFilter::Unassigned;
    let unassigned = app.filtered_linear_issues();
    assert_eq!(unassigned.len(), 1);
    assert_eq!(unassigned[0].identifier, "ENG-2");
}

#[test]
fn first_poll_registers_even_when_empty() {
    let mut live = LiveState::default();

    assert!(apply_git_poll(&mut live, poll(&[], &[])));
    assert!(live.git_poll_done);
}

#[test]
fn linear_filter_cycles_all_mine_unassigned() {
    assert_eq!(LinearIssueFilter::All.cycle(), LinearIssueFilter::Mine);
    assert_eq!(
        LinearIssueFilter::Mine.cycle(),
        LinearIssueFilter::Unassigned
    );
    assert_eq!(
        LinearIssueFilter::Unassigned.cycle(),
        LinearIssueFilter::All
    );
}

#[test]
fn linear_identifier_in_title_reads_the_title_prefix() {
    let cases = [
        ("[ENG-4140] feat: x", Some("ENG-4140")),
        ("  [eng-6416] feat: z", Some("ENG-6416")),
        ("[BORK-501] feat: card id", None),
        ("perf: index tags", None),
        ("[WIP] draft", None),
        ("[UTF-8x] encoding", None),
        ("fix: mention [ENG-1] later", None),
    ];

    for (title, expected) in cases {
        assert_eq!(
            crate::types::linear_identifier_in_title(title, "bork").as_deref(),
            expected,
            "{title}"
        );
    }
}

#[test]
fn partial_poll_keeps_status_of_unpolled_worktrees() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[("a", DIRTY), ("b", CLEAN)], &["a", "b"]));

    // A filtered round carries only 'a'. Blanking 'b' would make the prune
    // dialog read it as unknown and default it to Keep.
    apply_git_poll(&mut live, poll(&[("a", CLEAN)], &["a", "b"]));

    assert_eq!(live.worktree_statuses.get("a"), Some(&CLEAN));
    assert_eq!(live.worktree_statuses.get("b"), Some(&CLEAN));
}

/// A poll where every worktree is on a branch, which is the ordinary case.
pub(super) fn poll(
    statuses: &[(&str, WorktreeStatus)],
    branches: &[&str],
) -> crate::external::git::GitPollResult {
    let mut result = poll_with_existing(statuses, branches, branches);
    result
        .existing
        .extend(statuses.iter().map(|(n, _)| n.to_string()));
    result
}

#[test]
fn poll_drops_status_of_vanished_worktrees() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[("a", DIRTY), ("b", DIRTY)], &["a", "b"]));

    // Enumeration is complete, so absence from it means removal.
    let changed = apply_git_poll(&mut live, poll(&[], &["a"]));

    assert!(changed);
    assert!(!live.worktree_statuses.contains_key("b"));
    assert_eq!(live.worktree_statuses.get("a"), Some(&DIRTY));
}

#[test]
fn poll_keeps_status_of_a_worktree_on_a_detached_head() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[("a", DIRTY)], &["a"]));

    // A worktree on a detached HEAD reports no branch while still very
    // much existing. Keying eviction on branches would blank its dirty
    // state on every poll.
    apply_git_poll(&mut live, poll_with_existing(&[("a", DIRTY)], &[], &["a"]));

    assert_eq!(live.worktree_statuses.get("a"), Some(&DIRTY));
}

fn poll_with_existing(
    statuses: &[(&str, WorktreeStatus)],
    branches: &[&str],
    existing: &[&str],
) -> crate::external::git::GitPollResult {
    crate::external::git::GitPollResult {
        base: None,
        statuses: statuses.iter().map(|(n, s)| (n.to_string(), *s)).collect(),
        branches: branches
            .iter()
            .map(|n| (n.to_string(), format!("branch-{n}")))
            .collect(),
        existing: existing.iter().map(|n| n.to_string()).collect(),
    }
}

/// A review card parked in Done whose PR asks for `testuser` again.
pub(super) fn rerequested_review_in_done(reviewed_before: bool) -> App {
    let mut existing = test_issue("bork-1", Column::Done);
    existing.done_at = Some(1);
    existing.github_pr_links = vec![LinkedGithubPr {
        number: 7,
        imported: true,
        import_source: Some(PrImportSource::ReviewRequested),
    }];
    let mut app = test_app(vec![existing]);
    let mut pr = test_pr(7, "feature");
    pr.requested_reviewers = vec!["testuser".into()];
    let live = &mut app.project_mut().live;
    live.github_user = Some("testuser".into());
    live.review_requested_prs = vec![pr];
    if reviewed_before {
        live.reviewed_prs = vec![7];
    }
    live.pr_poll_done = true;
    app
}

/// A review card whose PR has `drafts` tuicr drafts and whose agent
/// session last reported `status` through its status hook.
fn review_card_with_drafts(drafts: u32, status: Option<AgentStatus>) -> App {
    let mut app = test_app(vec![issue_linked_to_pr(
        "bork-1",
        7,
        Some(PrImportSource::ReviewRequested),
    )]);
    let pr = test_pr(7, "feature");
    let live = &mut app.project_mut().live;
    live.tuicr_drafts.by_pr_url.insert(pr.url.clone(), drafts);
    live.review_requested_prs = vec![pr];
    live.active_sessions.insert("bork-bork-1".to_string());
    if let Some(status) = status {
        live.agent_statuses.insert(
            "bork-bork-1".to_string(),
            AgentStatusInfo {
                status,
                activity: None,
                updated_at: 0,
            },
        );
    }
    app
}

#[test]
fn review_imports_sort_below_own_work_in_a_column() {
    let own_a = test_issue("bork-1", Column::CodeReview);
    let review = issue_linked_to_pr("bork-2", 7, Some(PrImportSource::ReviewRequested));
    let own_b = test_issue("bork-3", Column::CodeReview);

    let mut review = review;
    review.column = Column::CodeReview;
    let app = test_app(vec![own_a, review, own_b]);

    let ids: Vec<&str> = app
        .project()
        .issues_in_column(Column::CodeReview, "")
        .into_iter()
        .map(|(_, issue)| issue.id.as_str())
        .collect();
    assert_eq!(ids, vec!["bork-1", "bork-3", "bork-2"]);
}

pub(super) fn set_status(app: &mut App, idx: usize, status: AgentStatus) {
    let session = app.project().issues[idx].session_name("bork");
    app.project_mut()
        .live
        .active_sessions
        .insert(session.clone());
    app.project_mut().live.agent_statuses.insert(
        session,
        AgentStatusInfo {
            status,
            activity: None,
            updated_at: 0,
        },
    );
}

#[test]
fn sync_prs_imports_drafts_into_in_progress_when_enabled() {
    // A draft is work in flight, so Code Review would be the wrong column.
    let mut app = test_app(vec![]);
    app.project_mut().config.auto_import_draft_prs = true;
    app.project_mut().live.user_prs = vec![draft_pr(1, "feature/wip")];
    app.project_mut().live.pr_poll_done = true;

    assert!(app.project_mut().sync_prs_as_issues().0);
    assert_eq!(app.project().issues.len(), 1);
    assert_eq!(app.project().issues[0].column, Column::InProgress);
}

#[test]
fn sync_prs_leaves_a_done_review_you_never_gave_in_done() {
    let mut app = rerequested_review_in_done(false);

    app.project_mut().sync_prs_as_issues();

    assert_eq!(app.project().issues[0].column, Column::Done);
}

#[test]
fn sync_prs_reopens_a_done_review_when_asked_again() {
    let mut app = rerequested_review_in_done(true);

    let (changed, message) = app.project_mut().sync_prs_as_issues();

    assert!(changed);
    assert_eq!(
        message.as_deref(),
        Some("Reopened 1 review for another look")
    );
    let issue = &app.project().issues[0];
    assert_eq!(issue.column, Column::CodeReview);
    assert_eq!(issue.done_at, None);
    assert_eq!(attention_of(&app), Some(Attention::ReReview));
}

#[test]
fn sync_prs_reports_a_draft_skip_once() {
    // The poll runs every minute; a standing toast would be noise.
    let mut app = test_app(vec![]);
    app.project_mut().live.user_prs = vec![draft_pr(1, "feature/wip")];
    app.project_mut().live.pr_poll_done = true;

    app.project_mut().sync_prs_as_issues();
    let (_, repeat) = app.project_mut().sync_prs_as_issues();

    assert_eq!(repeat, None);
}

#[test]
fn sync_prs_reports_again_when_the_draft_count_changes() {
    let mut app = test_app(vec![]);
    app.project_mut().live.user_prs = vec![draft_pr(1, "feature/wip")];
    app.project_mut().live.pr_poll_done = true;
    app.project_mut().sync_prs_as_issues();

    app.project_mut()
        .live
        .user_prs
        .push(draft_pr(2, "feature/other"));
    let (_, message) = app.project_mut().sync_prs_as_issues();

    assert!(message
        .expect("a new draft is worth saying")
        .contains("Skipped 2 draft PRs"),);
}

#[test]
fn sync_prs_skips_drafts_but_says_so() {
    // Silence here is indistinguishable from a broken board for anyone who
    // opens pull requests as drafts.
    let mut app = test_app(vec![]);
    app.project_mut().live.user_prs = vec![draft_pr(1, "feature/wip")];
    app.project_mut().live.pr_poll_done = true;

    let (changed, message) = app.project_mut().sync_prs_as_issues();

    assert!(app.project().issues.is_empty());
    assert!(!changed, "nothing was imported, so nothing to persist");
    let message = message.expect("the skip must be reported");
    assert!(message.contains("Skipped 1 draft PR"), "got: {message}");
    assert!(message.contains("auto_import_draft_prs"), "got: {message}");
}

#[test]
fn test_auto_assign_skips_a_worktree_still_being_created() {
    let mut app = test_app(vec![test_issue("bork-8", Column::InProgress)]);
    app.project_mut()
        .live
        .worktree_branches
        .insert("bork-8".into(), "bork-8/init-cli".into());
    app.project_mut()
        .worktrees_in_flight
        .insert("bork-8".into());
    assert!(!app.project_mut().auto_assign_worktrees());
    assert_eq!(app.project().issues[0].worktree, None);
}

#[test]
fn test_clear_stale_keeps_worktree_on_detached_head() {
    // Mid-rebase, a live worktree reports no branch for a poll cycle but
    // is still enumerated, so `existing`, not branch presence, must decide
    // staleness.
    let mut issue = test_issue("bork-1", Column::InProgress);
    issue.worktree = Some("bork-1".into());
    let mut app = test_app(vec![issue]);
    app.project_mut()
        .live
        .worktree_existing
        .insert("bork-1".into());
    let changed = app.project_mut().clear_stale_worktrees();
    assert!(!changed);
    assert_eq!(app.project().issues[0].worktree, Some("bork-1".into()));
}

#[test]
fn unchanged_poll_reports_no_change() {
    let mut live = LiveState::default();
    apply_git_poll(&mut live, poll(&[("a", DIRTY)], &["a"]));

    assert!(!apply_git_poll(&mut live, poll(&[("a", DIRTY)], &["a"])));
}

/// Your own card, finished in Done, holding PR 7, which someone else opened
/// and which now asks `testuser` for a review.
fn own_done_card_asked_to_review() -> App {
    let mut existing = test_issue("bork-1", Column::Done);
    existing.done_at = Some(1);
    existing.github_pr_links = vec![LinkedGithubPr {
        number: 7,
        imported: false,
        import_source: None,
    }];
    let mut app = test_app(vec![existing]);
    let mut pr = test_pr(7, "feature");
    pr.author = "teammate".into();
    pr.requested_reviewers = vec!["testuser".into()];
    let live = &mut app.project_mut().live;
    live.github_user = Some("testuser".into());
    live.review_requested_prs = vec![pr];
    live.review_prs_ready = Some(true);
    live.pr_poll_done = true;
    app
}

#[test]
fn a_done_card_whose_pr_asks_for_your_review_returns_to_code_review() {
    let mut app = own_done_card_asked_to_review();
    app.project_mut().sync_prs_as_issues();

    let issue = &app.project().issues[0];
    assert_eq!(issue.column, Column::CodeReview);
    assert_eq!(issue.done_at, None);
    assert_eq!(app.project().issues.len(), 1, "no second review card");
}

#[test]
fn a_reopened_card_moved_back_to_done_stays_there() {
    let mut app = own_done_card_asked_to_review();
    app.project_mut().sync_prs_as_issues();
    app.project_mut().issues[0].column = Column::Done;
    app.project_mut().sync_prs_as_issues();

    assert_eq!(app.project().issues[0].column, Column::Done);
}

#[test]
fn a_later_review_request_reopens_the_card_again() {
    let mut app = own_done_card_asked_to_review();
    app.project_mut().sync_prs_as_issues();
    app.project_mut().issues[0].column = Column::Done;
    let pr = app.project_mut().live.review_requested_prs.remove(0);
    app.project_mut().sync_prs_as_issues();
    app.project_mut().live.review_requested_prs = vec![pr];
    app.project_mut().sync_prs_as_issues();

    assert_eq!(app.project().issues[0].column, Column::CodeReview);
}

/// A card woken with `close_when`, its session running.
fn woken_app(mut issue: Issue, close_when: crate::types::CloseWhen) -> (App, String) {
    issue.close_when = Some(close_when);
    let mut app = test_app(vec![issue]);
    let session = app.project().issues[0].session_name(&app.project().config.project_name);
    app.project_mut()
        .live
        .active_sessions
        .insert(session.clone());
    (app, session)
}

fn set_agent_status(app: &mut App, session: &str, status: AgentStatus) {
    app.project_mut().live.agent_statuses.insert(
        session.to_string(),
        AgentStatusInfo {
            status,
            activity: None,
            updated_at: 0,
        },
    );
}

#[test]
fn a_woken_session_closes_only_after_its_agent_worked_and_went_idle() {
    let issue = Issue::new("bork-1", "Fix", Column::InProgress, AgentKind::Claude);
    let (mut app, session) = woken_app(issue, crate::types::CloseWhen::Idle);

    let mut closed = Vec::new();
    for status in [AgentStatus::Idle, AgentStatus::Busy, AgentStatus::Idle] {
        set_agent_status(&mut app, &session, status);
        closed.push(app.project_mut().take_finished_wakes());
    }

    assert_eq!(closed, vec![vec![], vec![], vec![session]]);
    assert_eq!(app.project().issues[0].close_when, None);
}

#[test]
fn a_session_woken_for_a_conflict_stays_open_until_the_conflict_is_gone() {
    use crate::types::MergeBlocker;
    let issue = issue_linked_to_pr("bork-1", 7, None);
    let (mut app, session) = woken_app(issue, crate::types::CloseWhen::ConflictResolved);
    let mut pr = test_pr(7, "feature");
    pr.merge_blocker = Some(MergeBlocker::Conflicts);
    app.project_mut().live.user_prs = vec![pr];
    set_agent_status(&mut app, &session, AgentStatus::Busy);
    app.project_mut().take_finished_wakes();
    set_agent_status(&mut app, &session, AgentStatus::Idle);

    let mut closed = Vec::new();
    // Stopped to ask before force-pushing, then GitHub still computing
    // after the push, then resolved.
    for blocker in [
        Some(MergeBlocker::Conflicts),
        Some(MergeBlocker::Computing),
        None,
    ] {
        app.project_mut().live.user_prs[0].merge_blocker = blocker;
        closed.push(app.project_mut().take_finished_wakes().len());
    }

    assert_eq!(closed, vec![0, 0, 1]);
}

#[test]
fn header_counts_failing_ci_only_when_there_is_some() {
    let mut app = test_app(vec![issue_linked_to_pr("bork-1", 7, None)]);
    app.project_mut().live.user_prs = vec![test_pr(7, "feature")];
    assert!(!header_text(&app).contains("CI failing"));

    app.project_mut().live.user_prs[0].checks = Some(crate::types::ChecksStatus::Failure);

    assert!(
        header_text(&app).contains("✗ 1 CI failing"),
        "{}",
        header_text(&app)
    );
}
