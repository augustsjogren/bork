use super::fork::{done_card, poll, rerequested_review_in_done, DAY};
use super::*;
use crate::activity::parse_github_timestamp;

const STALE_NOW: u64 = 1_796_047_509 + 10 * 86_400;

fn in_progress_with_agent_seen(app: &mut App, id: &str, secs_ago: u64) {
    let session = format!("bork-{id}");
    app.project_mut().live.agent_statuses.insert(
        session,
        AgentStatusInfo {
            status: AgentStatus::Idle,
            activity: None,
            updated_at: (STALE_NOW - secs_ago) * 1000,
        },
    );
}

#[test]
fn an_in_progress_card_idle_for_days_is_stale() {
    let mut app = test_app(vec![
        test_issue("bork-1", Column::InProgress),
        test_issue("bork-2", Column::InProgress),
        test_issue("bork-3", Column::InProgress),
    ]);
    in_progress_with_agent_seen(&mut app, "bork-1", 4 * 86_400);
    in_progress_with_agent_seen(&mut app, "bork-2", 3600);
    let project = app.project();

    assert_eq!(
        project.idle_for(&project.issues[0], STALE_NOW),
        Some(4 * 86_400)
    );
    assert_eq!(project.idle_for(&project.issues[1], STALE_NOW), None);
    assert_eq!(project.idle_for(&project.issues[2], STALE_NOW), None);
}

#[test]
fn only_in_progress_cards_go_stale() {
    let mut app = test_app(vec![test_issue("bork-1", Column::CodeReview)]);
    in_progress_with_agent_seen(&mut app, "bork-1", 30 * 86_400);
    let project = app.project();

    assert_eq!(project.idle_for(&project.issues[0], STALE_NOW), None);
}

#[test]
fn recent_pr_activity_keeps_a_card_fresh() {
    let mut issue = test_issue("bork-1", Column::InProgress);
    issue.github_pr_links.push(LinkedGithubPr {
        number: 7,
        imported: false,
        import_source: None,
    });
    let mut app = test_app(vec![issue]);
    in_progress_with_agent_seen(&mut app, "bork-1", 5 * 86_400);
    let mut pr = test_pr(7, "feature");
    pr.updated_at = "2026-12-09T14:05:09Z".to_string();
    app.project_mut().live.pr_statuses_by_number.insert(7, pr);
    let project = app.project();

    assert_eq!(project.idle_for(&project.issues[0], STALE_NOW), None);
}

#[test]
fn a_saved_activity_stamp_keeps_counting_after_the_session_is_gone() {
    let mut issue = test_issue("bork-1", Column::InProgress);
    issue.activity_at = Some(STALE_NOW - 5 * 86_400);
    let app = test_app(vec![issue]);
    let project = app.project();

    assert_eq!(
        project.idle_for(&project.issues[0], STALE_NOW),
        Some(5 * 86_400)
    );
}

#[test]
fn recording_stamps_unseen_cards_and_saves_only_big_steps() {
    let mut fresh = test_issue("bork-1", Column::InProgress);
    fresh.activity_at = None;
    let mut busy = test_issue("bork-2", Column::InProgress);
    busy.activity_at = Some(STALE_NOW - 7200);
    let mut ticking = test_issue("bork-3", Column::InProgress);
    ticking.activity_at = Some(STALE_NOW - 600);
    let mut app = test_app(vec![fresh, busy, ticking]);
    in_progress_with_agent_seen(&mut app, "bork-2", 0);
    in_progress_with_agent_seen(&mut app, "bork-3", 0);
    app.project_mut().live.pr_poll_done = true;

    app.project_mut().record_activity(STALE_NOW);

    let project = app.project();
    let stamps: Vec<_> = project
        .issues
        .iter()
        .map(|issue| issue.activity_at)
        .collect();
    assert_eq!(
        stamps,
        [Some(STALE_NOW), Some(STALE_NOW), Some(STALE_NOW - 600)]
    );
    assert!(project.state_dirty);
}

#[test]
fn recording_waits_for_the_first_pr_poll() {
    let mut issue = test_issue("bork-1", Column::InProgress);
    issue.activity_at = None;
    let mut app = test_app(vec![issue]);
    app.project_mut().live.pr_poll_done = false;

    app.project_mut().record_activity(STALE_NOW);

    assert_eq!(app.project().issues[0].activity_at, None);
}

#[test]
fn moving_a_card_counts_as_activity() {
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.move_to_column(Column::InProgress, 42);

    assert_eq!(issue.activity_at, Some(42));
}

#[test]
fn stale_cards_sort_below_active_ones() {
    let issues = [
        test_issue("bork-1", Column::InProgress),
        test_issue("bork-2", Column::InProgress),
    ];
    let items: Vec<(usize, &Issue)> = issues.iter().enumerate().collect();

    let ordered = column_order(items, |issue| issue.id == "bork-1", |_| false);

    let ids: Vec<&str> = ordered.iter().map(|(_, issue)| issue.id.as_str()).collect();
    assert_eq!(ids, ["bork-2", "bork-1"]);
}

#[test]
fn cards_that_need_you_sort_to_the_top_of_their_group() {
    let mut review = test_issue("bork-3", Column::CodeReview);
    review.github_pr_links = vec![crate::types::LinkedGithubPr {
        number: 7,
        imported: true,
        import_source: Some(crate::types::PrImportSource::ReviewRequested),
    }];
    let issues = [
        test_issue("bork-1", Column::CodeReview),
        test_issue("bork-2", Column::CodeReview),
        review,
    ];
    let items: Vec<(usize, &Issue)> = issues.iter().enumerate().collect();

    let ordered = column_order(items, |_| false, |issue| issue.id != "bork-1");

    let ids: Vec<&str> = ordered.iter().map(|(_, issue)| issue.id.as_str()).collect();
    assert_eq!(
        ids,
        ["bork-2", "bork-1", "bork-3"],
        "reviews stay below own work"
    );
}

/// As the current hooks write it: every status names what it's on.
#[test]
fn github_timestamps_parse_to_unix_seconds() {
    assert_eq!(
        parse_github_timestamp("2026-11-30T14:05:09Z"),
        Some(1_796_047_509)
    );
    assert_eq!(
        parse_github_timestamp("2000-02-29T00:00:00Z"),
        Some(951_782_400)
    );
    assert_eq!(parse_github_timestamp(""), None);
    assert_eq!(parse_github_timestamp("2026-11-30 14:05:09"), None);
}

#[test]
fn a_recorded_activity_stamp_keeps_an_import_untouched() {
    let app = stack_import_fixture(PrImportSource::ReviewRequested);
    let mut issue = app.project().issues[1].clone();

    issue.activity_at = Some(1_000);

    assert!(issue.is_untouched_pr_import());
}

fn cleared_ids(app: &App, now: u64) -> Vec<String> {
    app.project()
        .done_cards_to_clear(now)
        .into_iter()
        .map(|issue| issue.id)
        .collect()
}

#[test]
fn done_cards_past_the_ttl_are_cleared_and_fresh_ones_stay() {
    let mut app = test_app(vec![
        done_card("bork-1", 0),
        done_card("bork-2", 2 * DAY + 1),
        test_issue("bork-3", Column::CodeReview),
    ]);
    app.project_mut().config.done_card_ttl = 3 * DAY;

    assert_eq!(cleared_ids(&app, 3 * DAY), vec!["bork-1"]);
}

#[test]
fn done_cards_that_are_live_marked_or_coordinating_stay() {
    let mut mission = done_card("bork-3", 0);
    mission.kind = IssueKind::Mission;
    let mut app = test_app(vec![
        done_card("bork-1", 0),
        done_card("bork-2", 0),
        mission,
        done_card("bork-4", 0),
        done_card("bork-5", 0),
    ]);
    let project = app.project_mut();
    project.config.done_card_ttl = DAY;
    project
        .live
        .active_sessions
        .insert("bork-bork-1".to_string());
    project.marked_issues.insert("bork-2".to_string());
    project
        .live
        .done_clear_attempted
        .insert("bork-4".to_string());

    assert_eq!(cleared_ids(&app, 2 * DAY), vec!["bork-5"]);
}

#[test]
fn a_zero_done_card_ttl_keeps_every_done_card() {
    let app = test_app(vec![done_card("bork-1", 0)]);

    assert!(cleared_ids(&app, 100 * DAY).is_empty());
}

#[test]
fn a_done_review_asked_for_again_stays() {
    let mut app = rerequested_review_in_done(true);
    app.project_mut().config.done_card_ttl = DAY;
    assert!(app.project().needs_you(&app.project().issues[0]));

    assert!(cleared_ids(&app, 2 * DAY).is_empty());
}

fn released_ids(app: &App, now: u64) -> Vec<String> {
    app.project()
        .done_worktrees_to_release(now)
        .into_iter()
        .map(|issue| issue.id)
        .collect()
}

fn done_card_with_worktree(id: &str, done_at: u64) -> Issue {
    let mut issue = done_card(id, done_at);
    issue.worktree = Some(format!("{id}-work"));
    issue
}

fn link_pr(app: &mut App, index: usize, state: PrState) {
    let number = index as u32 + 1;
    let project = app.project_mut();
    project.issues[index].github_pr_links.push(LinkedGithubPr {
        number,
        imported: false,
        import_source: None,
    });
    let mut pr = test_pr(number, "feature");
    pr.state = state;
    project.live.pr_statuses_by_number.insert(number, pr);
}

#[test]
fn done_worktrees_past_the_ttl_are_released_and_fresh_ones_stay() {
    let mut app = test_app(vec![
        done_card_with_worktree("bork-1", 0),
        done_card_with_worktree("bork-2", 3 * 3600),
        done_card("bork-3", 0),
    ]);
    link_pr(&mut app, 0, PrState::Merged);
    link_pr(&mut app, 1, PrState::Merged);
    app.project_mut().config.done_worktree_ttl = 4 * 3600;

    assert_eq!(released_ids(&app, 4 * 3600), vec!["bork-1"]);
}

#[test]
fn done_worktrees_stay_until_their_pr_is_merged() {
    let mut app = test_app(vec![
        done_card_with_worktree("bork-1", 0),
        done_card_with_worktree("bork-2", 0),
        done_card_with_worktree("bork-3", 0),
    ]);
    link_pr(&mut app, 0, PrState::Open);
    link_pr(&mut app, 1, PrState::Closed);
    app.project_mut().config.done_worktree_ttl = 3600;

    assert!(released_ids(&app, DAY).is_empty());
}

#[test]
fn a_card_the_clear_sweep_took_keeps_its_worktree_for_that_sweep() {
    let mut app = test_app(vec![done_card_with_worktree("bork-1", 0)]);
    let project = app.project_mut();
    project.config.done_worktree_ttl = 3600;
    project
        .live
        .done_clear_attempted
        .insert("bork-1".to_string());

    assert!(released_ids(&app, DAY).is_empty());
}

#[test]
fn a_zero_done_worktree_ttl_keeps_every_worktree() {
    let app = test_app(vec![done_card_with_worktree("bork-1", 0)]);

    assert!(released_ids(&app, 100 * DAY).is_empty());
}

#[test]
fn a_released_worktree_remembers_its_branch_after_the_poll_drops_it() {
    let mut app = test_app(vec![done_card_with_worktree("bork-1", 0)]);
    link_pr(&mut app, 0, PrState::Merged);
    let project = app.project_mut();
    project.config.done_worktree_ttl = 3600;
    project
        .live
        .worktree_branches
        .insert("bork-1-work".to_string(), "work".to_string());
    let project_id = project.id();

    project.begin_done_worktree_release(DAY);
    apply_git_poll(&mut app.project_mut().live, poll(&[], &[]));
    crate::handler::archive_issue_in_app(&mut app, &project_id, "bork-1");

    assert_eq!(
        app.project().issues[0].released_worktree,
        Some(crate::types::ReleasedWorktree {
            dir: "bork-1-work".to_string(),
            branch: "work".to_string(),
        })
    );
}
