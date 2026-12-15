use super::*;

#[test]
fn the_done_ttl_keeps_a_dirty_worktree_without_asking() {
    let (root, config, _) = project_with_dirty_worktree();
    let project_id = root.path().to_path_buf();
    let mut issue = Issue::new("bork-1", "Dirty", Column::Done, config.agent_kind);
    issue.worktree = Some("bork-1-slug".into());

    let result = auto_clear_done_card(&config, &project_id, &issue);

    assert!(result.issues_to_delete.is_empty());
    assert!(result.force_clear_offers.is_empty());
    assert_eq!(result.message_kind, MessageKind::Warning);
    assert!(result.message.starts_with("Kept bork-1 in Done: "));
    assert!(root.path().join("bork-1-slug").exists());
}
