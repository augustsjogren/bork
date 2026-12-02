use super::*;
use crate::linear_start::attach_linear_from_titles;

fn untouched_pr_import(id: &str, title: &str, number: u32) -> Issue {
    use crate::types::{LinkedGithubPr, PrImportBaseline, PrImportSource};
    Issue {
        pr_import_baseline: Some(PrImportBaseline {
            title: title.into(),
            prompt: None,
            agent_kind: AgentKind::OpenCode,
            agent_mode: crate::types::AgentMode::Plan,
            number,
            source: PrImportSource::Authored,
            linear_identifier: None,
        }),
        github_pr_links: vec![LinkedGithubPr {
            number,
            imported: true,
            import_source: Some(PrImportSource::Authored),
        }],
        ..Issue::new(id, title, Column::CodeReview, AgentKind::OpenCode)
    }
}

#[test]
fn attach_linear_from_titles_links_ticketless_cards_and_keeps_imports_untouched() {
    let dir = setup_project();
    let root = dir.path();
    let imported = untouched_pr_import("test-1", "[ENG-4140] feat: tokenize", 7);
    assert!(imported.is_untouched_pr_import());
    let already_linked = Issue {
        linear_links: vec![crate::types::LinkedLinear::from_identifier("ENG-1".into())],
        ..Issue::new("test-2", "[ENG-2] fix", Column::Todo, AgentKind::OpenCode)
    };
    let board_id = Issue::new("test-3", "[TEST-9] card", Column::Todo, AgentKind::OpenCode);
    config::save_state(
        &config::AppState {
            issues: vec![imported, already_linked, board_id],
            ..Default::default()
        },
        root,
    )
    .unwrap();

    let preview = attach_linear_from_titles(root, true).unwrap();
    assert!(config::load_state(root).issues[0].linear_links.is_empty());
    let attached = attach_linear_from_titles(root, false).unwrap();

    let expected = vec![("test-1".to_string(), "ENG-4140".to_string())];
    assert_eq!(preview, expected);
    assert_eq!(attached, expected);
    let issues = config::load_state(root).issues;
    assert_eq!(issues[0].linear_identifiers(), vec!["ENG-4140"]);
    assert!(issues[0].is_untouched_pr_import());
    assert_eq!(issues[1].linear_identifiers(), vec!["ENG-1"]);
    assert!(issues[2].linear_links.is_empty());
}
