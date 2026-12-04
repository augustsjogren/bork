use super::fork::mark;
use super::*;
use crate::handler::pr_blockers::send_prompts;
use crate::types::{ChecksStatus, PrStatus};

fn app_with_pr_cards(prs: &[(&str, ChecksStatus)]) -> App {
    let mut app = test_app();
    let project = app.project_mut();
    for (index, (id, checks)) in prs.iter().enumerate() {
        let number = index as u32 + 1;
        let mut issue = test_issue(id, Column::Todo);
        issue.github_pr_links.push(LinkedGithubPr {
            number,
            imported: false,
            import_source: None,
        });
        project.issues.push(issue);
        project.live.pr_statuses_by_number.insert(
            number,
            PrStatus {
                number,
                checks: Some(*checks),
                ..Default::default()
            },
        );
    }
    app
}

fn message(app: &App) -> Option<(&str, MessageKind)> {
    app.message
        .as_ref()
        .map(|(text, kind)| (text.as_str(), *kind))
}

#[test]
fn a_card_whose_pr_is_green_gets_no_prompt() {
    let mut app = app_with_pr_cards(&[("bork-1", ChecksStatus::Success)]);

    act(&mut app, Action::FixPrBlockers);

    assert_eq!(
        message(&app),
        Some(("bork-1 has nothing blocking", MessageKind::Warning))
    );
}

#[test]
fn a_blocked_card_without_a_session_is_started_to_receive_the_prompt() {
    let mut app = app_with_pr_cards(&[("bork-1", ChecksStatus::Failure)]);
    let ctx = app.action_context();

    let post = handle_action(&mut app, Action::FixPrBlockers, &ctx, &test_channels());

    assert!(matches!(
        post,
        PostAction::Launch {
            open_popup: false,
            ..
        }
    ));
    assert!(app.launches_in_flight.contains("bork-1"));
    assert_eq!(
        message(&app),
        Some(("Starting bork-1 to send its PR blockers", MessageKind::Info))
    );
}

#[test]
fn every_marked_card_is_checked_on_its_own() {
    let mut app = app_with_pr_cards(&[
        ("bork-1", ChecksStatus::Failure),
        ("bork-2", ChecksStatus::Success),
    ]);
    mark(&mut app, &["bork-1", "bork-2"]);

    act(&mut app, Action::FixPrBlockers);

    assert_eq!(
        message(&app),
        Some((
            "Starting bork-1 to send its PR blockers; bork-2 has nothing blocking",
            MessageKind::Warning
        ))
    );
}

#[test]
fn a_failed_send_is_reported_after_the_skipped_cards() {
    let result = send_prompts(
        Path::new("/tmp/bork-pr-blockers-test"),
        vec![(
            "bork-1".into(),
            "bork-no-such-session".into(),
            "PR #1 is blocked".into(),
        )],
        vec!["bork-2 has nothing blocking".into()],
    );

    assert_eq!(result.message_kind, MessageKind::Warning);
    assert!(
        result
            .message
            .starts_with("bork-2 has nothing blocking; bork-1: "),
        "{}",
        result.message
    );
    assert!(!result.message.contains("Sent"), "{}", result.message);
}
