use super::fork::mark;
use super::*;

#[test]
fn a_member_card_names_its_mission_in_the_footer() {
    let (app, member) = member_card_app();

    let rows = card_rows(&app, &member, 44, crate::app::CardSize::Full);

    let footer = &rows[rows.len() - 2];
    assert!(footer.contains("◆ Roadmap"), "{footer}");
    assert!(!footer.contains('◈'), "{footer}");
    assert!(rows[0].contains("ENG-4140"), "{}", rows[0]);
}

#[test]
fn the_mission_chip_hides_while_the_board_shows_only_that_mission() {
    let (mut app, member) = member_card_app();
    app.set_mission_filter(Some("bork-1".into()));

    let rows = card_rows(&app, &member, 44, crate::app::CardSize::Full);

    assert!(
        !rows[rows.len() - 2].contains('◆'),
        "{}",
        rows[rows.len() - 2]
    );
}

#[test]
fn a_narrow_member_card_drops_the_mission_chip_before_the_linear_id() {
    let (app, mut member) = member_card_app();
    member
        .linear_links
        .push(LinkedLinear::from_identifier("ENG-4141".into()));

    let too_narrow = card_rows(&app, &member, 24, crate::app::CardSize::Full);
    let just_enough = card_rows(&app, &member, 25, crate::app::CardSize::Full);

    let footer = &too_narrow[too_narrow.len() - 2];
    assert!(footer.contains("◈ ENG-4141"), "{footer}");
    assert!(!footer.contains('◆'), "{footer}");
    let footer = &just_enough[just_enough.len() - 2];
    assert!(footer.contains("◈ ENG-4141 ◆ Roa..."), "{footer}");
}

#[test]
fn a_member_of_a_done_mission_shows_no_mission_chip() {
    let (mut app, member) = member_card_app();
    app.project_mut().issues[0].column = Column::Done;

    let rows = card_rows(&app, &member, 44, crate::app::CardSize::Full);

    assert!(
        !rows[rows.len() - 2].contains('◆'),
        "{}",
        rows[rows.len() - 2]
    );
}

#[test]
fn a_narrow_mission_card_keeps_its_id_with_the_short_badge() {
    let app = stack_test_app(2);
    let issue = Issue {
        kind: IssueKind::Mission,
        ..test_issue("bork-12", Column::Todo)
    };

    let narrow = card_rows(&app, &issue, 20, crate::app::CardSize::Full);
    let wide = card_rows(&app, &issue, 40, crate::app::CardSize::Full);

    assert!(narrow[0].contains(" bork-12 · ◆ "), "{}", narrow[0]);
    assert!(wide[0].contains(" bork-12 · mission "), "{}", wide[0]);
}

#[test]
fn a_mission_card_has_a_double_border_and_a_marked_title() {
    let app = stack_test_app(2);
    let mission = Issue {
        kind: IssueKind::Mission,
        ..test_issue("bork-12", Column::Todo)
    };
    let orchestrator = Issue {
        kind: IssueKind::Orchestrator,
        ..test_issue("bork-13", Column::Todo)
    };

    let unselected = |issue: &Issue| {
        card_rows_with_selection(&app, issue, 40, crate::app::CardSize::Full, false)
    };
    let mission_rows = unselected(&mission);
    let orchestrator_rows = unselected(&orchestrator);

    assert!(mission_rows[0].starts_with('╔'), "{}", mission_rows[0]);
    assert!(mission_rows[1].contains("[M] "), "{}", mission_rows[1]);
    assert!(
        orchestrator_rows[0].starts_with('┌'),
        "{}",
        orchestrator_rows[0]
    );
    assert!(
        !orchestrator_rows[1].contains('◆'),
        "{}",
        orchestrator_rows[1]
    );
}

#[test]
fn mission_key_on_a_card_without_any_missions_warns() {
    let mut app = app_with_issues();

    act(&mut app, Action::Mission);

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(
        app.message.as_ref().map(|(text, _)| text.as_str()),
        Some("No missions yet: create a card with kind Mission first")
    );
}

/// `app_with_issues` with `bork-3` as a mission; the cursor is on `bork-1`.
fn app_with_mission_bork_3() -> App {
    let mut app = app_with_issues();
    app.project_mut().issues[2].kind = IssueKind::Mission;
    app
}

#[test]
fn mission_key_puts_a_card_in_the_picked_mission_and_again_takes_it_out() {
    let mut app = app_with_mission_bork_3();

    act(&mut app, Action::Mission);
    assert_eq!(app.input_mode, InputMode::LinkPicker);
    act(&mut app, Action::LinkPickerSelect);

    assert_eq!(
        app.project().issues[0].mission_id.as_deref(),
        Some("bork-3")
    );
    assert_eq!(app.input_mode, InputMode::Normal);

    act(&mut app, Action::Mission);
    act(&mut app, Action::LinkPickerSelect);

    assert_eq!(app.project().issues[0].mission_id, None);
}

#[test]
fn mission_key_with_marks_moves_every_marked_card_but_missions() {
    let mut app = app_with_mission_bork_3();
    for id in ["bork-1", "bork-2", "bork-3"] {
        app.project_mut().marked_issues.insert(id.to_string());
    }

    act(&mut app, Action::Mission);

    assert_eq!(
        app.link_picker
            .as_ref()
            .map(|picker| picker.purpose.clone()),
        Some(PickerPurpose::Mission {
            issue_ids: vec!["bork-1".to_string(), "bork-2".to_string()],
        })
    );
    act(&mut app, Action::LinkPickerSelect);

    assert_eq!(
        mission_ids(&app),
        vec![Some("bork-3"), Some("bork-3"), None]
    );
    assert!(app.project().marked_issues.is_empty());
    assert_eq!(
        app.message.as_ref().map(|(text, _)| text.as_str()),
        Some("Added 2 cards to mission bork-3")
    );
}

fn mission_ids(app: &App) -> Vec<Option<&str>> {
    app.project()
        .issues
        .iter()
        .map(|issue| issue.mission_id.as_deref())
        .collect()
}

#[test]
fn a_marked_set_only_partly_in_the_mission_joins_it_then_leaves_together() {
    let mut app = app_with_mission_bork_3();
    app.project_mut().issues[1].mission_id = Some("bork-3".into());

    mark(&mut app, &["bork-1", "bork-2"]);
    act(&mut app, Action::Mission);
    act(&mut app, Action::LinkPickerSelect);
    assert_eq!(
        mission_ids(&app),
        vec![Some("bork-3"), Some("bork-3"), None]
    );

    mark(&mut app, &["bork-1", "bork-2"]);
    act(&mut app, Action::Mission);
    act(&mut app, Action::LinkPickerSelect);
    assert_eq!(mission_ids(&app), vec![None, None, None]);
    assert_eq!(
        app.message.as_ref().map(|(text, _)| text.as_str()),
        Some("Took 2 cards out of mission bork-3")
    );
}

#[test]
fn picking_another_mission_moves_the_card_there() {
    let mut app = app_with_mission_bork_3();
    app.project_mut().issues[1].kind = IssueKind::Mission;
    // A mission tops its column, so keep it out of the selected card's.
    app.project_mut().issues[1].column = Column::InProgress;
    app.project_mut().issues[0].mission_id = Some("bork-2".into());

    act(&mut app, Action::Mission);
    act(&mut app, Action::LinkPickerDown);
    act(&mut app, Action::LinkPickerSelect);

    assert_eq!(
        app.project().issues[0].mission_id.as_deref(),
        Some("bork-3")
    );
    assert_eq!(
        app.message.as_ref().map(|(text, _)| text.as_str()),
        Some("Added bork-1 to mission bork-3")
    );
}

fn app_with_mission_session(session_id: &str) -> App {
    let mut app = app_with_issues();
    let mission = &mut app.project_mut().issues[0];
    mission.kind = IssueKind::Mission;
    mission.record_session(mission.agent_kind, session_id.to_string(), None);
    app
}

#[test]
fn second_mission_handoff_press_offers_the_fresh_restart() {
    let mut app = app_with_mission_session("s-1");
    app.project_mut()
        .handoffs_requested
        .insert("bork-1".to_string(), Some("s-1".to_string()));

    act(&mut app, Action::Mission);

    assert_eq!(app.input_mode, InputMode::Confirm);
    assert!(matches!(
        app.take_confirm_action(),
        Some(ConfirmAction::RestartMission { mission_id, .. }) if mission_id == "bork-1"
    ));
}

#[test]
fn restarting_a_mission_forgets_its_conversation_and_relaunches() {
    let mut app = app_with_mission_session("s-1");
    app.project_mut()
        .handoffs_requested
        .insert("bork-1".to_string(), Some("s-1".to_string()));
    let project_id = app.active_project_id();
    let (tx, _rx) = mpsc::channel();

    restart_mission_in_app(&mut app, &tx, &project_id, "bork-1");

    let mission = &app.project().issues[0];
    assert_eq!(mission.current_session_id(), None);
    assert!(app.project().handoffs_requested.is_empty());
    assert!(app.launches_in_flight.contains("bork-1"));
}

#[test]
fn restarting_a_mission_waits_for_an_in_flight_launch() {
    let mut app = app_with_mission_session("s-1");
    app.launches_in_flight.insert("bork-1".to_string());
    let project_id = app.active_project_id();
    let (tx, _rx) = mpsc::channel();

    restart_mission_in_app(&mut app, &tx, &project_id, "bork-1");

    assert_eq!(app.project().issues[0].current_session_id(), Some("s-1"));
}

/// `test_multi_app` with a mission `alpha-2` (member `alpha-1`) on the
/// focused board, so the sidebar has 3 project rows then 1 mission row.
fn test_multi_app_with_mission() -> App {
    let mut app = test_multi_app();
    let mut mission = test_issue("alpha-2", Column::InProgress);
    mission.kind = IssueKind::Mission;
    let project = app.active_project_mut();
    project.issues[0].mission_id = Some("alpha-2".into());
    project.issues.push(mission);
    app.sidebar.as_mut().unwrap().focused = true;
    app.input_mode = InputMode::Sidebar;
    app
}

#[test]
fn sidebar_navigation_runs_through_missions() {
    let mut app = test_multi_app_with_mission();
    app.sidebar.as_mut().unwrap().selected = 2;

    handle_sidebar(&mut app, Action::SidebarDown);
    assert_eq!(
        app.sidebar_selected_mission_id().as_deref(),
        Some("alpha-2")
    );

    handle_sidebar(&mut app, Action::SidebarDown);
    assert_eq!(app.sidebar.as_ref().unwrap().selected, 0);

    handle_sidebar(&mut app, Action::SidebarUp);
    assert_eq!(
        app.sidebar_selected_mission_id().as_deref(),
        Some("alpha-2")
    );
}

#[test]
fn sidebar_select_on_a_mission_toggles_its_filter() {
    let mut app = test_multi_app_with_mission();
    app.sidebar.as_mut().unwrap().selected = 3;

    let post = handle_sidebar(&mut app, Action::SidebarSelect);

    assert!(matches!(post, PostAction::None));
    assert_eq!(
        app.active_project().mission_filter.as_deref(),
        Some("alpha-2")
    );
    assert_eq!(app.input_mode, InputMode::Normal);

    handle_sidebar(&mut app, Action::SidebarSelect);
    assert_eq!(app.active_project().mission_filter, None);
}

#[test]
fn sidebar_lists_missions_under_projects() {
    let mut app = test_multi_app_with_mission();
    app.set_mission_filter(Some("alpha-2".into()));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        crate::ui::sidebar::SIDEBAR_WIDTH,
        8,
    ))
    .unwrap();

    terminal
        .draw(|frame| crate::ui::sidebar::render_sidebar(frame, &app, frame.area()))
        .unwrap();

    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        })
        .collect();
    assert!(rows[5].contains("Missions"));
    assert!(rows[6].contains('◆'));
    assert!(!rows[6].contains("0/1"));
}

#[test]
fn the_selected_mission_row_is_one_even_bar_and_the_box_fits_its_rows() {
    let mut app = test_multi_app_with_mission();
    app.project_mut().issues[0].column = Column::Done;
    app.sidebar.as_mut().unwrap().selected = 3;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        crate::ui::sidebar::SIDEBAR_WIDTH,
        12,
    ))
    .unwrap();

    terminal
        .draw(|frame| crate::ui::sidebar::render_sidebar(frame, &app, frame.area()))
        .unwrap();

    let buffer = terminal.backend().buffer();
    let inner = 1..crate::ui::sidebar::SIDEBAR_WIDTH - 1;
    let styles: std::collections::HashSet<_> = inner
        .clone()
        .map(|x| (buffer[(x, 6)].fg, buffer[(x, 6)].modifier))
        .collect();
    assert_eq!(styles.len(), 1, "{styles:?}");
    assert_eq!(buffer[(0, 7)].symbol(), "└");
    assert_eq!(buffer[(0, 8)].symbol(), " ");
}

#[test]
fn a_card_created_while_filtered_to_a_mission_joins_it() {
    let mut app = test_multi_app_with_mission();
    app.input_mode = InputMode::Normal;
    app.set_mission_filter(Some("alpha-2".into()));
    let ctx = app.action_context();

    app.open_dialog(&ctx);
    app.dialog.as_mut().unwrap().title = "Next step".to_string();
    submit_dialog(&mut app, &ctx);

    let created = app.active_project().issues.last().unwrap();
    assert_eq!(created.title, "Next step");
    assert_eq!(created.mission_id.as_deref(), Some("alpha-2"));
}

#[test]
fn deleting_the_filtered_mission_clears_the_filter() {
    let mut app = test_multi_app_with_mission();
    app.set_mission_filter(Some("alpha-2".into()));
    let project_id = app.active_project_id();

    assert!(delete_issue_from_app(&mut app, &project_id, "alpha-2").is_some());

    assert_eq!(app.active_project().mission_filter, None);
    let visible = app.active_project().issues_in_column(Column::Todo, "");
    assert_eq!(visible.len(), 1);
}

#[test]
fn a_selected_mission_row_survives_a_project_leaving_the_list() {
    let mut app = test_multi_app_with_mission();
    app.sidebar.as_mut().unwrap().selected = 3;
    let gamma_id = app.projects[2].id();

    app.remove_projects(&[gamma_id]);

    assert_eq!(app.sidebar.as_ref().unwrap().selected, 2);
    assert_eq!(
        app.sidebar_selected_mission_id().as_deref(),
        Some("alpha-2")
    );
}

#[test]
fn sidebar_down_from_a_vanished_row_wraps_to_the_top() {
    let mut app = test_multi_app_with_mission();
    app.sidebar.as_mut().unwrap().selected = 3;
    app.active_project_mut().issues[1].column = Column::Done;

    handle_sidebar(&mut app, Action::SidebarDown);

    assert_eq!(app.sidebar.as_ref().unwrap().selected, 0);
}

#[test]
fn project_only_sidebar_actions_ignore_mission_rows() {
    let mut app = test_multi_app_with_mission();
    app.sidebar.as_mut().unwrap().selected = 3;
    let order_before: Vec<ProjectId> = app.projects.iter().map(|p| p.id()).collect();
    let lanes_before = app.sidebar.as_ref().unwrap().swimlanes.clone();

    handle_sidebar(&mut app, Action::SidebarToggleSwimlane);
    handle_sidebar(&mut app, Action::SidebarMoveUp);

    let order_after: Vec<ProjectId> = app.projects.iter().map(|p| p.id()).collect();
    assert_eq!(order_after, order_before);
    assert_eq!(app.sidebar.as_ref().unwrap().swimlanes, lanes_before);
    assert_eq!(app.sidebar.as_ref().unwrap().selected, 3);
}

#[test]
fn a_handoff_asked_of_an_earlier_session_asks_again() {
    let mut app = app_with_mission_session("s-2");
    app.project_mut()
        .handoffs_requested
        .insert("bork-1".to_string(), Some("s-1".to_string()));

    act(&mut app, Action::Mission);

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(
        app.project().handoffs_requested.get("bork-1"),
        Some(&Some("s-2".to_string()))
    );
}

/// A board with mission `bork-1` "Roadmap" and its member `bork-2`, which
/// also carries a Linear ticket.
fn member_card_app() -> (App, Issue) {
    let mut app = test_app();
    let mission = Issue {
        kind: IssueKind::Mission,
        title: "Roadmap".into(),
        ..test_issue("bork-1", Column::InProgress)
    };
    let member = Issue {
        mission_id: Some("bork-1".into()),
        linear_links: vec![LinkedLinear {
            id: "id".into(),
            identifier: "ENG-4140".into(),
            url: String::new(),
            imported: false,
        }],
        ..test_issue("bork-2", Column::Todo)
    };
    app.project_mut().issues = vec![mission, member.clone()];
    (app, member)
}
