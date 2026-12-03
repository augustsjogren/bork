//! `b` on a card: tell its agent what blocks the card's open PRs (failing
//! checks, requested changes, review threads waiting on the author) and ask it
//! to fix them and push. The agent reads the details itself with `gh`.

use crate::app::Project;
use crate::types::{ChecksStatus, Issue, PrState, PrStatus, ReviewDecision};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrBlockers {
    pub number: u32,
    pub checks_failing: bool,
    pub changes_requested: bool,
    pub threads: u32,
}

impl PrBlockers {
    pub fn of(pr: &PrStatus) -> Option<Self> {
        if pr.state != PrState::Open {
            return None;
        }
        let blockers = Self {
            number: pr.number,
            checks_failing: matches!(pr.checks, Some(ChecksStatus::Failure | ChecksStatus::Error)),
            changes_requested: pr.review == Some(ReviewDecision::ChangesRequested),
            threads: pr.threads_awaiting_you(),
        };
        let blocked = blockers.checks_failing || blockers.changes_requested || blockers.threads > 0;
        blocked.then_some(blockers)
    }

    fn reasons(&self) -> String {
        let mut reasons = Vec::new();
        if self.checks_failing {
            reasons.push("checks failing".to_string());
        }
        if self.changes_requested {
            reasons.push("changes requested".to_string());
        }
        match self.threads {
            0 => {}
            1 => reasons.push("1 unresolved review thread".to_string()),
            count => reasons.push(format!("{count} unresolved review threads")),
        }
        reasons.join(", ")
    }

    fn has_feedback(&self) -> bool {
        self.changes_requested || self.threads > 0
    }
}

impl Project {
    pub fn pr_blockers(&self, issue: &Issue) -> Vec<PrBlockers> {
        self.open_pr_numbers(issue)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|number| self.pr_by_number(number))
            .filter_map(PrBlockers::of)
            .collect()
    }
}

/// Typed into the agent's input, so it stays on one line.
pub fn blockers_prompt(blocked: &[PrBlockers]) -> String {
    let summary = match blocked {
        [only] => format!("PR #{} is blocked: {}.", only.number, only.reasons()),
        _ => {
            let each = blocked
                .iter()
                .map(|pr| format!("#{} ({})", pr.number, pr.reasons()))
                .collect::<Vec<_>>()
                .join(", ");
            format!("These PRs are blocked: {each}.")
        }
    };

    let mut reads = Vec::new();
    if blocked.iter().any(|pr| pr.checks_failing) {
        reads.push("the failing checks with `gh pr checks <number>` and `gh run view <run-id> --log-failed`");
    }
    if blocked.iter().any(PrBlockers::has_feedback) {
        reads.push("the review feedback with `gh pr view <number> --comments` and the unresolved review threads with `gh api graphql`");
    }

    format!(
        "{summary} Read {}. Fix what is valid, commit and push. Where you disagree with a review comment, reply on its thread instead of changing the code.",
        reads.join(", and ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_pr(number: u32) -> PrStatus {
        PrStatus {
            number,
            state: PrState::Open,
            checks: Some(ChecksStatus::Success),
            ..Default::default()
        }
    }

    #[test]
    fn a_green_open_pr_is_not_blocked() {
        assert_eq!(PrBlockers::of(&open_pr(1)), None);
    }

    #[test]
    fn pending_checks_and_a_closed_pr_do_not_count() {
        let pending = PrStatus {
            checks: Some(ChecksStatus::Pending),
            ..open_pr(1)
        };
        let merged = PrStatus {
            state: PrState::Merged,
            checks: Some(ChecksStatus::Failure),
            ..open_pr(2)
        };

        assert_eq!(PrBlockers::of(&pending), None);
        assert_eq!(PrBlockers::of(&merged), None);
    }

    #[test]
    fn threads_you_spoke_last_on_do_not_block() {
        let pr = PrStatus {
            unresolved_threads: 2,
            unresolved_threads_by_you: 2,
            ..open_pr(1)
        };

        assert_eq!(PrBlockers::of(&pr), None);
    }

    #[test]
    fn failing_checks_alone_ask_only_for_the_check_logs() {
        let pr = PrStatus {
            checks: Some(ChecksStatus::Error),
            ..open_pr(42)
        };
        let prompt = blockers_prompt(&[PrBlockers::of(&pr).unwrap()]);

        assert!(prompt.starts_with("PR #42 is blocked: checks failing. Read the failing checks"));
        assert!(!prompt.contains("gh pr view"));
        assert!(!prompt.contains('\n'));
    }

    #[test]
    fn review_feedback_asks_for_comments_and_threads() {
        let pr = PrStatus {
            review: Some(ReviewDecision::ChangesRequested),
            unresolved_threads: 3,
            unresolved_threads_by_you: 1,
            ..open_pr(7)
        };
        let prompt = blockers_prompt(&[PrBlockers::of(&pr).unwrap()]);

        assert!(prompt.starts_with(
            "PR #7 is blocked: changes requested, 2 unresolved review threads. Read the review feedback"
        ));
        assert!(!prompt.contains("gh run view"));
        assert!(prompt.contains("commit and push"));
    }

    #[test]
    fn several_blocked_prs_are_listed_with_their_reasons() {
        let failing = PrStatus {
            checks: Some(ChecksStatus::Failure),
            ..open_pr(1)
        };
        let threaded = PrStatus {
            unresolved_threads: 1,
            ..open_pr(2)
        };
        let blocked: Vec<_> = [failing, threaded]
            .iter()
            .filter_map(PrBlockers::of)
            .collect();
        let prompt = blockers_prompt(&blocked);

        assert!(prompt.starts_with(
            "These PRs are blocked: #1 (checks failing), #2 (1 unresolved review thread). Read the failing checks"
        ));
        assert!(prompt.contains(", and the review feedback"));
    }
}
