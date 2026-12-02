//! Tests for missions (`crate::missions`), using the ops test helpers.

use super::*;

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

    let mission_id = assign_mission(root, "TEST-1", &["test-2".into(), "Test-3".into()]).unwrap();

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
