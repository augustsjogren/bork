//! Starting the cards queued from the Linear picker.

use super::*;

/// Fires the Linear "move to started" mutation for any card that just
/// entered `InProgress`, queued by `Project::move_issue_to_column`. Silent on
/// success (a background sync, not a user action); surfaces a failure once.
pub(super) fn spawn_pending_linear_starts(
    app: &mut App,
    ctx: &ActionContext,
    action_tx: &mpsc::Sender<ActionResult>,
) {
    let project = app.context_project_mut(ctx);
    let pending_assigns = project.take_pending_linear_assigns();
    let pending_starts = project.take_pending_linear_starts();

    for linear_id in pending_assigns {
        let tx = action_tx.clone();
        thread::spawn(move || {
            if let Err(e) = linear::assign_to_me(&linear_id) {
                let _ = tx.send(ActionResult {
                    message: format!("Started the card but couldn't self-assign it in Linear: {e}"),
                    message_kind: MessageKind::Warning,
                    ..Default::default()
                });
            }
        });
    }

    for (linear_id, team_key) in pending_starts {
        let tx = action_tx.clone();
        thread::spawn(move || {
            if let Err(e) = linear::move_to_started(&linear_id, &team_key) {
                let _ = tx.send(ActionResult {
                    message: format!("Started the card but couldn't update Linear: {e}"),
                    message_kind: MessageKind::Warning,
                    ..Default::default()
                });
            }
        });
    }
}
