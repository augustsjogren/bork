//! Linear pickup: linking cards to the tickets they name, queueing picker
//! starts and self-assigns, and adopting PRs whose branch names a ticket.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use crate::app::Project;
use crate::config;
use crate::types::{LinkedGithubPr, PrState};

/// Attach the Linear ticket each ticketless card names in its title's
/// `[ABC-123]` prefix. An untouched PR import gets the ticket in its import
/// baseline too, so it stays untouched and can still fold into a stack card.
/// Returns `(issue id, ticket)` for every card changed, or that would change
/// with `dry_run`.
pub fn attach_linear_from_titles(
    project_root: &Path,
    dry_run: bool,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut state = config::load_state(project_root);
    let config = config::load_config_from(project_root);

    let mut attached = Vec::new();
    for issue in &mut state.issues {
        if !issue.linear_links.is_empty() {
            continue;
        }
        let Some(identifier) =
            crate::types::linear_identifier_in_title(&issue.title, &config.project_name)
        else {
            continue;
        };
        attached.push((issue.id.clone(), identifier.clone()));
        if dry_run {
            continue;
        }

        let untouched = issue.is_untouched_pr_import();
        issue
            .linear_links
            .push(crate::types::LinkedLinear::from_identifier(
                identifier.clone(),
            ));
        if let Some(baseline) = issue.pr_import_baseline.as_mut().filter(|_| untouched) {
            baseline.linear_identifier = Some(identifier);
        }
    }

    if !dry_run && !attached.is_empty() {
        config::save_state(&state, project_root)?;
    }
    Ok(attached)
}

impl Project {
    /// Identifiers of Linear links known only by identifier (attached from a
    /// title or by hand), for the Linear worker to look up.
    pub fn unresolved_linear_identifiers(&self) -> Vec<String> {
        self.issues
            .iter()
            .flat_map(|issue| &issue.linear_links)
            .filter(|link| link.id.is_empty())
            .map(|link| link.identifier.clone())
            .collect()
    }

    /// Fill the Linear id and url of identifier-only links from tickets the
    /// worker looked up. Returns whether any link changed.
    pub fn fill_linear_links(&mut self, found: &[crate::external::linear::LinearIssue]) -> bool {
        let mut changed = false;
        for link in self
            .issues
            .iter_mut()
            .flat_map(|issue| &mut issue.linear_links)
        {
            if !link.id.is_empty() {
                continue;
            }
            let Some(ticket) = found
                .iter()
                .find(|ticket| ticket.identifier.eq_ignore_ascii_case(&link.identifier))
            else {
                continue;
            };
            link.id = ticket.id.clone();
            link.url = ticket.url.clone();
            changed = true;
        }
        changed
    }

    /// Queue a Linear "move to started" request for `self.issues[idx]`'s
    /// linked ticket, if it has one — however it got linked (auto-imported,
    /// or attached by hand through the edit dialog; both matter equally
    /// here, unlike the PR-lifecycle checks that only care about imports).
    /// Also queues a self-assign when the ticket isn't already yours —
    /// starting a card claims it, same as picking one up from the picker.
    ///
    /// A ticket still sitting in `Triage` is skipped for the status move: work
    /// starting on it is investigative, not a commitment to the ticket's
    /// workflow, so its state is left for the user to change by hand.
    ///
    /// Cards imported from a PR are skipped: the PR means the work already
    /// started, so its ticket may be In Review or Done, and its PR title can
    /// name a teammate's ticket. So is a link known only by identifier, which
    /// has no Linear id to act on.
    pub fn queue_linear_start(&mut self, idx: usize) {
        let issue = &self.issues[idx];
        if issue.is_any_pr_imported() {
            return;
        }
        let Some(link) = issue
            .linear_links
            .first()
            .filter(|link| !link.id.is_empty())
        else {
            return;
        };
        let Some(team_key) = link.identifier.split('-').next() else {
            return;
        };
        let current_state = self
            .live
            .linear_issues
            .iter()
            .chain(self.live.linear_unassigned_issues.iter())
            .find(|i| i.id == link.id)
            .map(|i| i.state_name.as_str());
        let already_mine = self.live.linear_issues.iter().any(|i| i.id == link.id);
        if !already_mine {
            self.pending_linear_assigns.push(link.id.clone());
        }
        if current_state.is_some_and(|s| s.eq_ignore_ascii_case("triage")) {
            return;
        }
        self.pending_linear_starts
            .push((link.id.clone(), team_key.to_string()));
    }

    /// Drain Linear "move to started" requests queued this tick — by a
    /// column move into `InProgress`, or by starting a session. The handler
    /// owns the action channel needed to fire these in the background, so it
    /// calls this after dispatching.
    pub fn take_pending_linear_starts(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_linear_starts)
    }

    /// Drain Linear self-assign requests queued alongside `queue_linear_start`.
    pub fn take_pending_linear_assigns(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_linear_assigns)
    }

    /// Link every polled PR whose head branch starts with `<id>-` or `<id>/`,
    /// for the card id or a linked Linear ticket, to that card, unless some card already claims the PR.
    /// Returns how many links were added.
    pub(crate) fn adopt_prs_by_branch_prefix(&mut self) -> usize {
        let claimed: HashSet<u32> = self
            .issues
            .iter()
            .flat_map(|issue| issue.pr_numbers())
            .collect();

        let candidates: Vec<(u32, String)> = self
            .live
            .user_prs
            .iter()
            .chain(self.live.review_requested_prs.iter())
            .filter(|pr| pr.state == PrState::Open && !pr.is_cross_repository)
            .filter(|pr| !claimed.contains(&pr.number))
            .map(|pr| (pr.number, pr.head_branch.to_lowercase()))
            .collect();

        let mut adopted = 0;
        for (number, branch) in candidates {
            let Some(issue) = self.issues.iter_mut().find(|issue| {
                issue.branch_ids().any(|id| {
                    branch.starts_with(&format!("{id}-")) || branch.starts_with(&format!("{id}/"))
                })
            }) else {
                continue;
            };
            if issue.pr_numbers().contains(&number) {
                continue;
            }
            issue.github_pr_links.push(LinkedGithubPr {
                number,
                imported: false,
                import_source: None,
            });
            adopted += 1;
        }
        adopted
    }
}

/// Polls between clearing the identifiers Linear didn't return, so a ticket
/// created or shared after its card was linked still resolves (~15 minutes).
pub(crate) const LINEAR_LOOKUP_MISS_RESET_POLLS: u32 = 20;

/// Publish the identifiers every board holds without a Linear id for the
/// Linear worker's next poll.
pub(crate) fn sync_linear_lookup(app: &crate::app::App, lookup: &Mutex<Vec<String>>) {
    let mut unresolved: Vec<String> = app
        .projects
        .iter()
        .flat_map(|project| project.unresolved_linear_identifiers())
        .collect();
    unresolved.sort();
    unresolved.dedup();
    if let Ok(mut shared) = lookup.lock() {
        *shared = unresolved;
    }
}

/// Best-effort like the unassigned fetch: a failed lookup retries next poll.
pub(crate) fn look_up_identifiers(
    wanted: &[String],
    misses: &mut HashSet<String>,
) -> Vec<crate::external::linear::LinearIssue> {
    let asking: Vec<String> = wanted
        .iter()
        .filter(|identifier| !misses.contains(*identifier))
        .cloned()
        .collect();
    if asking.is_empty() {
        return Vec::new();
    }
    let Ok(found) = crate::external::linear::fetch_issues_by_identifier(&asking) else {
        return Vec::new();
    };
    for identifier in &asking {
        if !found
            .iter()
            .any(|issue| issue.identifier.eq_ignore_ascii_case(identifier))
        {
            misses.insert(identifier.clone());
        }
    }
    found
}
