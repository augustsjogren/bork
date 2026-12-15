//! Handler side of missions: the picker toggle and restarting mission control.

use super::*;

/// Take `issue_ids` out of the highlighted mission when they are all already
/// in it (its row is ticked), otherwise put them all in it, then close the
/// picker and drop the marks.
pub(super) fn toggle_selected_mission(app: &mut App, ctx: &ActionContext, issue_ids: &[String]) {
    let Some(selected) = app.link_picker().map(|picker| picker.selected) else {
        return;
    };
    let candidates = app.link_picker_candidates();
    let Some((mission_id, _, all_members)) = candidates.get(selected).cloned() else {
        return;
    };
    app.close_overlay();

    let query = app.search_query.clone();
    let project = app.context_project_mut(ctx);
    let message = if all_members {
        let left = crate::ops::leave_mission_in(&mut project.issues, &mission_id, issue_ids);
        format!("Took {} out of mission {mission_id}", cards_label(&left))
    } else {
        let assigned = crate::ops::assign_mission_in(&mut project.issues, &mission_id, issue_ids);
        if let Err(e) = assigned {
            app.set_error(format!("{e:#}"));
            return;
        }
        format!("Added {} to mission {mission_id}", cards_label(issue_ids))
    };
    project.clear_marks();
    project.mark_dirty();
    project.clamp_all_rows(&query);
    app.set_message(message);
}

/// One card by id, several by count, so a long marked set stays one line.
fn cards_label(ids: &[String]) -> String {
    match ids {
        [id] => id.clone(),
        _ => count_of(ids.len(), "card"),
    }
}

/// Forget mission control's conversation in memory, then relaunch it through
/// the normal launch path with `replace_running`, which kills the old
/// session on the launch thread. Forgetting first means any launch that
/// races this one starts fresh too instead of resuming the old conversation.
pub(super) fn restart_mission_in_app(
    app: &mut App,
    action_tx: &mpsc::Sender<ActionResult>,
    project_id: &ProjectId,
    mission_id: &str,
) {
    if app.is_launching(&LaunchKey::new(project_id, mission_id)) {
        app.set_warning("A launch for this mission is already in progress; try again once it's up");
        return;
    }
    let Some(project) = app.find_project_mut(project_id) else {
        app.set_warning("Project no longer available");
        return;
    };
    project.handoffs_requested.remove(mission_id);
    let Some(mission) = project
        .issues
        .iter_mut()
        .find(|issue| issue.id.eq_ignore_ascii_case(mission_id))
    else {
        app.set_warning(format!("{mission_id} is no longer on the board"));
        return;
    };
    mission.forget_session(mission.agent_kind);
    let fresh = mission.clone();
    project.mark_dirty();
    let config = project.config.clone();

    let options = agent::LaunchOptions {
        replace_running: true,
        ..Default::default()
    };
    spawn_launches_with(
        app,
        action_tx,
        project_id,
        vec![fresh],
        config,
        false,
        options,
    );
    app.set_message("Restarting mission control with a fresh session...");
}
