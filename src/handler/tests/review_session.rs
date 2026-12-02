use super::*;
use crate::handler::review_session::review_branch;

#[test]
fn a_review_card_that_already_ran_resumes_where_it_was() {
    let mut issue = test_issue("bork-1", Column::CodeReview);
    issue.github_pr_links.push(LinkedGithubPr {
        number: 7,
        imported: true,
        import_source: Some(PrImportSource::ReviewRequested),
    });
    assert!(is_fresh_review(&issue));

    issue
        .sessions
        .insert(issue.agent_kind, "earlier".to_string());

    assert!(!is_fresh_review(&issue));
}

#[test]
fn a_stack_review_checks_out_the_top_open_member() {
    let mut app = stack_test_app(3);
    app.project_mut().live.github_stacks[0].pull_requests[2].state = PrState::Merged;
    let mut issue = test_issue("bork-1", Column::CodeReview);
    issue.github_stack = Some(42);
    issue.stack_review_import = Some(crate::types::StackReviewImport {
        stack_number: 42,
        requested_prs: vec![1],
        generated_prompt: String::new(),
    });

    assert_eq!(
        review_branch(app.project(), &issue),
        Some("branch-2".to_string())
    );
}
