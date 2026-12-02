use super::*;

#[test]
fn identifier_only_links_and_pr_imports_queue_no_linear_start() {
    let resolved_link = |identifier: &str| crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: identifier.to_string(),
        url: "https://linear.app/x".to_string(),
        imported: false,
    };
    let mut identifier_only = test_issue("bork-1", Column::Todo);
    identifier_only
        .linear_links
        .push(crate::types::LinkedLinear::from_identifier("ENG-1".into()));
    let mut review = issue_linked_to_pr("bork-2", 7, Some(PrImportSource::ReviewRequested));
    review.linear_links.push(resolved_link("ENG-2"));
    let mut authored = issue_linked_to_pr("bork-3", 8, Some(PrImportSource::Authored));
    authored.linear_links.push(resolved_link("ENG-3"));
    let mut app = test_app(vec![identifier_only, review, authored]);

    for idx in 0..3 {
        app.project_mut().queue_linear_start(idx);
    }

    assert!(app.project_mut().take_pending_linear_starts().is_empty());
    assert!(app.project().pending_linear_assigns.is_empty());
}

#[test]
fn looked_up_tickets_fill_identifier_only_links_and_keep_imports_untouched() {
    let mut app = test_app(vec![]);
    let mut pr = test_pr(1, "cursor/tokenize-6493");
    pr.title = "[ENG-4140] feat(parser): tokenize".into();
    app.project_mut().live.user_prs = vec![pr];
    app.project_mut().live.pr_poll_done = true;
    app.project_mut().sync_prs_as_issues();
    assert_eq!(
        app.project().unresolved_linear_identifiers(),
        vec!["ENG-4140"]
    );
    let ticket = crate::external::linear::LinearIssue {
        id: "linear-uuid".into(),
        identifier: "ENG-4140".into(),
        title: "Pagination".into(),
        url: "https://linear.app/acme/issue/ENG-4140".into(),
        branch_name: String::new(),
        priority: 0,
        state_name: "In Review".into(),
        team_key: "DOCS".into(),
    };

    assert!(app
        .project_mut()
        .fill_linear_links(std::slice::from_ref(&ticket)));
    assert!(!app.project_mut().fill_linear_links(&[ticket]));

    let issue = &app.project().issues[0];
    assert_eq!(issue.linear_links[0].id, "linear-uuid");
    assert_eq!(
        issue.linear_links[0].url,
        "https://linear.app/acme/issue/ENG-4140"
    );
    assert!(issue.is_untouched_pr_import());
    assert!(app.project().unresolved_linear_identifiers().is_empty());
}

#[test]
fn moving_a_card_with_no_linear_link_queues_nothing() {
    let mut app = test_app(vec![test_issue("bork-1", Column::Todo)]);

    app.project_mut().move_issue_right("");

    assert!(app.project_mut().take_pending_linear_starts().is_empty());
}

#[test]
fn moving_a_linked_card_to_in_progress_queues_a_linear_start() {
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.linear_links.push(crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: "ENG-42".to_string(),
        url: "https://linear.app/x".to_string(),
        imported: true,
    });
    let mut app = test_app(vec![issue]);

    app.project_mut().move_issue_right("");

    assert_eq!(
        app.project_mut().take_pending_linear_starts(),
        vec![("linear-uuid".to_string(), "ENG".to_string())]
    );
}

#[test]
fn moving_a_manually_attached_linear_card_also_queues_a_start() {
    // Attached via the edit dialog's Linear tab, not the picker's
    // "import" flow, so `imported` is false — the start mutation must
    // still fire, since the ticket is just as much yours either way.
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.linear_links.push(crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: "ENG-42".to_string(),
        url: "https://linear.app/x".to_string(),
        imported: false,
    });
    let mut app = test_app(vec![issue]);

    app.project_mut().move_issue_right("");

    assert_eq!(
        app.project_mut().take_pending_linear_starts(),
        vec![("linear-uuid".to_string(), "ENG".to_string())]
    );
}

#[test]
fn moving_past_in_progress_does_not_re_queue() {
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.linear_links.push(crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: "ENG-42".to_string(),
        url: "https://linear.app/x".to_string(),
        imported: true,
    });
    let mut app = test_app(vec![issue]);

    app.project_mut().move_issue_right(""); // Todo -> InProgress
    app.project_mut().take_pending_linear_starts();
    app.project_mut().move_issue_right(""); // InProgress -> CodeReview

    assert!(app.project_mut().take_pending_linear_starts().is_empty());
}

#[test]
fn starting_an_already_assigned_linked_card_does_not_requeue_assign() {
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.linear_links.push(crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: "ENG-42".to_string(),
        url: "https://linear.app/x".to_string(),
        imported: false,
    });
    let mut app = test_app(vec![issue]);
    app.project_mut().live.linear_issues =
        vec![test_linear_issue("linear-uuid", "ENG-42", "Already mine")];

    app.project_mut().move_issue_right("");

    assert!(app.project_mut().take_pending_linear_assigns().is_empty());
}

#[test]
fn starting_an_unassigned_linked_card_also_queues_a_self_assign() {
    let mut issue = test_issue("bork-1", Column::Todo);
    issue.linear_links.push(crate::types::LinkedLinear {
        id: "linear-uuid".to_string(),
        identifier: "ENG-42".to_string(),
        url: "https://linear.app/x".to_string(),
        imported: false,
    });
    let mut app = test_app(vec![issue]);
    // Not in live.linear_issues: not yours yet.

    app.project_mut().move_issue_right("");

    assert_eq!(
        app.project_mut().take_pending_linear_assigns(),
        vec!["linear-uuid".to_string()]
    );
}
