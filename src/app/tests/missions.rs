use super::fork::set_status;
use super::*;

fn no_limit() -> crate::automation::Slots {
    crate::automation::Slots::new(false, None, 0)
}

/// Mission `bork-1` with member `bork-2` in To Do, mission control's
/// status hook reporting Idle, and PRs polled.
fn mission_notes_app() -> App {
    let mission = Issue {
        kind: IssueKind::Mission,
        ..test_issue("bork-1", Column::InProgress)
    };
    let member = Issue {
        mission_id: Some("bork-1".into()),
        ..test_issue("bork-2", Column::Todo)
    };
    let mut app = test_app(vec![member, mission]);
    set_status(&mut app, 1, AgentStatus::Idle);
    app.project_mut().live.pr_poll_done = true;
    app
}

#[test]
fn moves_by_the_user_or_by_a_busy_mission_control_are_not_noted() {
    let mut app = mission_notes_app();
    app.project_mut().collect_mission_notes();

    app.project_mut().move_issue_right("");
    app.project_mut().collect_mission_notes();
    set_status(&mut app, 1, AgentStatus::Busy);
    app.project_mut().issues[0].column = Column::CodeReview;
    app.project_mut().collect_mission_notes();

    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(std::time::Instant::now(), &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );
}

#[test]
fn a_member_agent_waiting_on_an_approval_is_noted_once_while_it_flaps() {
    let mut app = mission_notes_app();
    app.project_mut().collect_mission_notes();

    for status in [
        AgentStatus::WaitingPermission,
        AgentStatus::Busy,
        AgentStatus::WaitingPermission,
    ] {
        set_status(&mut app, 0, status);
        app.project_mut().collect_mission_notes();
    }
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(written(&due), vec!["bork-2: agent waiting on an approval"]);
}

#[test]
fn a_member_getting_its_first_pr_is_noted_once() {
    let mut app = mission_notes_app();
    app.project_mut().collect_mission_notes();

    app.project_mut().issues[0]
        .github_pr_links
        .push(LinkedGithubPr {
            number: 7,
            imported: false,
            import_source: None,
        });
    let mut pr = test_pr(7, "feature");
    pr.review = Some(crate::types::ReviewDecision::ReviewRequired);
    app.project_mut().live.user_prs = vec![pr.clone()];
    app.project_mut().collect_mission_notes();
    app.project_mut().live.user_prs.clear();
    app.project_mut().collect_mission_notes();
    app.project_mut().live.user_prs = vec![pr];
    app.project_mut().collect_mission_notes();
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(written(&due), vec!["bork-2 (#7): PR opened"]);
}

#[test]
fn a_member_whose_session_vanishes_mid_run_is_noted() {
    let mut app = mission_notes_app();
    app.project_mut().collect_mission_notes_at(0);

    set_status(&mut app, 0, AgentStatus::Busy);
    app.project_mut().collect_mission_notes_at(100);
    let session = app.project().issues[0].session_name("bork");
    app.project_mut().live.active_sessions.remove(&session);
    app.project_mut().collect_mission_notes_at(200);
    app.project_mut().collect_mission_notes_at(260);
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(written(&due), vec!["bork-2: agent stopped while working"]);
}

#[test]
fn a_member_left_idle_after_a_short_run_is_noted_once() {
    let mut app = mission_notes_app();
    let idle_after = crate::mission_notes::IDLE_AFTER.as_secs();
    app.project_mut().collect_mission_notes_at(0);

    set_status(&mut app, 0, AgentStatus::Busy);
    app.project_mut().collect_mission_notes_at(100);
    set_status(&mut app, 0, AgentStatus::Idle);
    app.project_mut().collect_mission_notes_at(130);
    app.project_mut()
        .collect_mission_notes_at(130 + idle_after - 1);
    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(std::time::Instant::now(), &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );
    app.project_mut().collect_mission_notes_at(130 + idle_after);
    app.project_mut()
        .collect_mission_notes_at(130 + 10 * idle_after);
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(
        written(&due),
        vec!["bork-2: agent idle for 2 min, waiting for input"]
    );
}

#[test]
fn a_member_idle_when_the_board_starts_is_not_noted() {
    let mut app = mission_notes_app();
    set_status(&mut app, 0, AgentStatus::Idle);
    app.project_mut().collect_mission_notes_at(0);
    app.project_mut().collect_mission_notes_at(10_000);

    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(std::time::Instant::now(), &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );
}

#[test]
fn a_member_agent_going_idle_after_a_long_run_is_noted() {
    let mut app = mission_notes_app();
    let long_run = crate::mission_notes::LONG_RUN.as_secs();
    app.project_mut().collect_mission_notes_at(0);

    set_status(&mut app, 0, AgentStatus::Busy);
    app.project_mut().collect_mission_notes_at(100);
    set_status(&mut app, 0, AgentStatus::Idle);
    app.project_mut()
        .collect_mission_notes_at(100 + long_run - 1);
    set_status(&mut app, 0, AgentStatus::Busy);
    app.project_mut().collect_mission_notes_at(10_000);
    set_status(&mut app, 0, AgentStatus::WaitingPermission);
    app.project_mut().collect_mission_notes_at(10_060);
    set_status(&mut app, 0, AgentStatus::Busy);
    app.project_mut().collect_mission_notes_at(10_120);
    set_status(&mut app, 0, AgentStatus::WaitingInput);
    app.project_mut().collect_mission_notes_at(10_000 + 25 * 60);
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(
        written(&due),
        vec![
            "bork-2: agent waiting on an approval",
            "bork-2: agent finished after 25 min",
        ]
    );
}

#[test]
fn a_member_taken_out_or_removed_from_the_board_is_noted() {
    let mut app = mission_notes_app();
    let mut second = test_issue("bork-3", Column::Todo);
    second.mission_id = Some("bork-1".into());
    app.project_mut().issues.push(second);
    app.project_mut().collect_mission_notes();

    app.project_mut().issues[0].mission_id = None;
    app.project_mut()
        .issues
        .retain(|issue| issue.id != "bork-3");
    app.project_mut().collect_mission_notes();
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    let mut notes = written(&due);
    notes.sort();
    assert_eq!(
        notes,
        vec![
            "bork-2 left the mission",
            "bork-3: card removed from the board",
        ]
    );
}

#[test]
fn muting_a_mission_drops_notes_already_queued() {
    let mut app = mission_notes_app();
    app.project_mut().collect_mission_notes();
    app.project_mut().issues[0].column = Column::CodeReview;
    app.project_mut().collect_mission_notes();

    app.project_mut().issues[1].mission_notes_off = true;

    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(std::time::Instant::now(), &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );
}

#[test]
fn missions_sort_to_the_top_of_their_column() {
    let mut review = issue_linked_to_pr("bork-1", 7, Some(PrImportSource::ReviewRequested));
    review.column = Column::Todo;
    let own = test_issue("bork-2", Column::Todo);
    let mission = Issue {
        kind: IssueKind::Mission,
        ..test_issue("bork-3", Column::Todo)
    };
    let orchestrator = Issue {
        kind: IssueKind::Orchestrator,
        ..test_issue("bork-4", Column::Todo)
    };
    let app = test_app(vec![review, own, mission, orchestrator]);

    let ids: Vec<&str> = app
        .project()
        .issues_in_column(Column::Todo, "")
        .into_iter()
        .map(|(_, issue)| issue.id.as_str())
        .collect();

    assert_eq!(ids, vec!["bork-3", "bork-2", "bork-4", "bork-1"]);
}

#[test]
fn a_card_does_not_move_up_past_a_mission() {
    let mission = Issue {
        kind: IssueKind::Mission,
        ..test_issue("bork-1", Column::Todo)
    };
    let mut app = test_app(vec![mission, test_issue("bork-2", Column::Todo)]);
    app.project_mut().cursor.rows[0] = 1;

    app.project_mut().move_issue_up("");

    let ids: Vec<&str> = app
        .project()
        .issues_in_column(Column::Todo, "")
        .into_iter()
        .map(|(_, issue)| issue.id.as_str())
        .collect();
    assert_eq!(ids, vec!["bork-1", "bork-2"]);
    assert_eq!(app.project().cursor.rows[0], 1);
}

/// `bork-1` leads a mission with members `bork-2` (Done) and `bork-3`;
/// `bork-4` is outside it.
fn mission_board() -> App {
    let mut mission = test_issue("bork-1", Column::InProgress);
    mission.kind = IssueKind::Mission;
    let mut done_member = test_issue("bork-2", Column::Done);
    done_member.mission_id = Some("bork-1".into());
    let mut member = test_issue("bork-3", Column::Todo);
    member.mission_id = Some("bork-1".into());
    test_app(vec![
        mission,
        done_member,
        member,
        test_issue("bork-4", Column::Todo),
    ])
}

#[test]
fn mission_filter_shows_the_mission_and_its_members() {
    let mut app = mission_board();

    app.set_mission_filter(Some("bork-1".into()));

    let project = app.active_project();
    let visible: Vec<&str> = Column::ALL
        .iter()
        .flat_map(|column| project.issues_in_column(*column, ""))
        .map(|(_, issue)| issue.id.as_str())
        .collect();
    assert_eq!(visible, vec!["bork-3", "bork-1", "bork-2"]);
}

#[test]
fn the_header_names_the_filtered_mission() {
    let mut app = mission_board();
    app.set_mission_filter(Some("bork-1".into()));

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 1)).unwrap();
    terminal
        .draw(|frame| crate::ui::status_bar::render_header(frame, &app, frame.area()))
        .unwrap();
    let header: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();

    assert!(header.contains("\u{25c6} Test issue bork-1  "), "{header}");
}

#[test]
fn toggle_mission_filter_follows_the_selected_card_and_clears_again() {
    let mut app = mission_board();
    let ctx = app.action_context();

    app.toggle_mission_filter(&ctx);
    assert_eq!(
        app.active_project().mission_filter.as_deref(),
        Some("bork-1")
    );
    app.toggle_mission_filter(&ctx);
    assert_eq!(app.active_project().mission_filter, None);

    app.project_mut().cursor.lane = 1;
    app.toggle_mission_filter(&ctx);
    assert_eq!(
        app.active_project().mission_filter.as_deref(),
        Some("bork-1")
    );
}

#[test]
fn toggle_mission_filter_warns_on_a_card_outside_any_mission() {
    let mut app = mission_board();
    app.project_mut().cursor.rows[0] = 1;
    let ctx = app.action_context();

    app.toggle_mission_filter(&ctx);

    assert_eq!(app.active_project().mission_filter, None);
    assert!(app.message().is_some());
}

#[test]
fn mission_notes_open_for_the_selected_cards_mission() {
    let mut app = mission_board();
    let ctx = app.action_context();

    app.open_mission_notes(&ctx);

    assert_eq!(app.input_mode(), InputMode::DebugInspector);
    assert_eq!(
        app.debug_inspector()
            .map(|inspector| inspector.title.as_str()),
        Some("Notes: Test issue bork-1")
    );
}

#[test]
fn enter_on_a_note_moves_the_cursor_to_its_card() {
    let mut app = mission_board();
    let ctx = app.action_context();
    app.open_text_popup(
        "Notes".into(),
        "[2026-11-12 14:04] bork-1 (#7): PR opened\n[1794328049] bork-9: PR merged".into(),
    );
    app.debug_inspector_mut().unwrap().cursor = Some(0);

    app.open_card_from_note(&ctx);

    assert_eq!(app.input_mode(), InputMode::Normal);
    assert_eq!(
        app.active_project()
            .selected_issue("")
            .map(|issue| issue.id.as_str()),
        Some("bork-1")
    );

    app.open_text_popup("Notes".into(), "[1794328049] bork-9: PR merged".into());
    app.debug_inspector_mut().unwrap().cursor = Some(0);
    app.open_card_from_note(&ctx);
    assert!(app.message().is_some());
}

#[test]
fn esc_clears_the_mission_filter() {
    let mut app = mission_board();
    app.set_mission_filter(Some("bork-1".into()));
    let ctx = app.action_context();

    app.clear_search(&ctx);

    assert_eq!(app.active_project().mission_filter, None);
}

#[test]
fn external_merge_clears_a_mission_filter_whose_mission_is_gone() {
    let mut app = mission_board();
    app.set_mission_filter(Some("bork-1".into()));

    app.project_mut().merge_external_state(AppState {
        issues: vec![test_issue("bork-3", Column::Todo)],
        ..Default::default()
    });

    assert_eq!(app.active_project().mission_filter, None);
}

fn written(due: &crate::mission_notes::DueNotes) -> Vec<String> {
    due.writes
        .iter()
        .flat_map(|(_, notes)| notes.iter().map(|note| note.text.clone()))
        .collect()
}

#[test]
fn a_member_moved_elsewhere_is_written_and_nudged_once() {
    let mut app = mission_notes_app();
    let now = std::time::Instant::now();
    app.project_mut().collect_mission_notes();
    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(now, &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );

    app.project_mut().issues[0].column = Column::CodeReview;
    app.project_mut().collect_mission_notes();
    let due = app
        .project_mut()
        .take_due_mission_notes(now, &mut no_limit());

    assert_eq!(written(&due), vec!["bork-2 moved to Code Review"]);
    assert_eq!(due.nudges.len(), 1);
    assert_eq!(due.nudges[0].mission_id, "bork-1");
    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(now, &mut no_limit()),
        crate::mission_notes::DueNotes::default()
    );
}

#[test]
fn a_member_with_a_pr_is_named_with_its_pr_number() {
    let mut app = mission_notes_app();
    app.project_mut().issues[0]
        .github_pr_links
        .push(LinkedGithubPr {
            number: 7,
            imported: false,
            import_source: None,
        });
    app.project_mut().live.user_prs = vec![test_pr(7, "feature")];
    app.project_mut().collect_mission_notes();

    app.project_mut().live.user_prs[0].merge_blocker = Some(MergeBlocker::Blocked);
    app.project_mut().collect_mission_notes();
    app.project_mut().live.user_prs[0].state = PrState::Merged;
    app.project_mut().collect_mission_notes();
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    assert_eq!(
        written(&due),
        vec![
            "bork-2 (#7): PR approved and green, but GitHub blocks the merge",
            "bork-2 (#7): PR merged",
        ]
    );
}

#[test]
fn a_card_removed_with_an_unmerged_pr_asks_the_writer_how_the_pr_ended() {
    let mut app = mission_notes_app();
    app.project_mut().issues[0]
        .github_pr_links
        .push(LinkedGithubPr {
            number: 7,
            imported: true,
            import_source: Some(PrImportSource::Authored),
        });
    app.project_mut().live.user_prs = vec![test_pr(7, "feature")];
    app.project_mut().collect_mission_notes();

    app.project_mut().issues.remove(0);
    app.project_mut().live.user_prs.clear();
    app.project_mut().collect_mission_notes();
    let due = app
        .project_mut()
        .take_due_mission_notes(std::time::Instant::now(), &mut no_limit());

    let note = &due.writes[0].1[0];
    assert_eq!(note.pr_to_check, Some(7));
    assert_eq!(
        note.resolved(Some(PrState::Merged)),
        "bork-2 (#7): card removed from the board, PR merged"
    );
    assert_eq!(
        note.resolved(Some(PrState::Open)),
        "bork-2 (#7): card removed from the board"
    );
    assert_eq!(
        note.resolved(None),
        "bork-2 (#7): card removed from the board"
    );
}

#[test]
fn the_cards_file_lists_members_and_is_handed_out_only_when_it_changes() {
    let mut app = mission_notes_app();
    app.project_mut().issues[0]
        .github_pr_links
        .push(LinkedGithubPr {
            number: 7,
            imported: false,
            import_source: None,
        });
    let mut pr = test_pr(7, "feature");
    pr.is_draft = true;
    app.project_mut().live.user_prs = vec![pr];

    let first = app.project_mut().take_changed_mission_cards();
    assert_eq!(
        first,
        vec![(
            "bork-1".to_string(),
            "# Cards in bork-1\n\nWritten by bork whenever a card changes; edits are overwritten.\n\n\
| Card | Column | PR | Needs | Title |\n| --- | --- | --- | --- | --- |\n\
| bork-2 | To Do | #7 draft |  | Test issue bork-2 |\n"
                .to_string()
        )]
    );
    assert!(app.project_mut().take_changed_mission_cards().is_empty());

    app.project_mut().issues[0].column = Column::CodeReview;
    let changed = app.project_mut().take_changed_mission_cards();
    assert!(
        changed[0].1.contains("| bork-2 | Code Review |"),
        "{changed:?}"
    );
}

#[test]
fn nudges_wait_for_a_reported_idle_and_the_nudge_interval() {
    let mut app = mission_notes_app();
    let start = std::time::Instant::now();
    app.project_mut().collect_mission_notes();
    set_status(&mut app, 1, AgentStatus::WaitingInput);
    app.project_mut().issues[0].column = Column::CodeReview;
    app.project_mut().collect_mission_notes();

    let due = app
        .project_mut()
        .take_due_mission_notes(start, &mut no_limit());
    assert_eq!(written(&due).len(), 1);
    assert!(due.nudges.is_empty());

    set_status(&mut app, 1, AgentStatus::Idle);
    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(start, &mut no_limit())
            .nudges
            .len(),
        1
    );

    app.project_mut().issues[0].column = Column::Done;
    app.project_mut().collect_mission_notes();
    assert!(app
        .project_mut()
        .take_due_mission_notes(start, &mut no_limit())
        .nudges
        .is_empty());
    let later = start + crate::mission_notes::NUDGE_INTERVAL;
    assert_eq!(
        app.project_mut()
            .take_due_mission_notes(later, &mut no_limit())
            .nudges
            .len(),
        1
    );
}

#[test]
fn a_nudge_without_a_free_slot_waits_and_goes_out_once_one_frees() {
    let mut app = mission_notes_app();
    let now = std::time::Instant::now();
    app.project_mut().collect_mission_notes();
    app.project_mut().issues[0].column = Column::CodeReview;
    app.project_mut().collect_mission_notes();

    let paused = crate::automation::Slots::new(true, None, 0);
    let held = app
        .project_mut()
        .take_due_mission_notes(now, &mut paused.clone());
    let later = app
        .project_mut()
        .take_due_mission_notes(now, &mut no_limit());

    assert_eq!(written(&held), vec!["bork-2 moved to Code Review"]);
    assert!(held.nudges.is_empty());
    assert_eq!(later.nudges.len(), 1);
}
