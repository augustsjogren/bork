//! Card activity: when a card last saw agent or PR activity, which In
//! Progress cards have gone stale, and which Done cards the TTL sweep clears.

use crate::app::Project;
use crate::types::{Column, Issue, PrState};

/// How long an In Progress card can go without agent or PR activity before it
/// sinks to the bottom of its column.
pub(crate) const STALE_AFTER_SECS: u64 = 3 * 86_400;

/// Granularity of the saved `Issue::activity_at`, keeping state.json writes
/// rare while staying far finer than `STALE_AFTER_SECS`.
pub(crate) const ACTIVITY_SAVE_STEP_SECS: u64 = 3600;

/// Seconds since the Unix epoch for a GitHub `updatedAt` such as
/// `2026-11-30T14:05:09Z`. GitHub always answers in UTC with a `Z` suffix.
pub(crate) fn parse_github_timestamp(text: &str) -> Option<u64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut date_parts = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (
        date_parts.next()?.ok()?,
        date_parts.next()?.ok()?,
        date_parts.next()?.ok()?,
    );
    let mut time_parts = time.splitn(3, ':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: f64 = time_parts.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second as i64;
    u64::try_from(secs).ok()
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

impl Project {
    /// How long an In Progress card has gone without agent or PR activity,
    /// once that passes `STALE_AFTER_SECS`. A card with neither an agent
    /// status nor a PR has no activity to measure and never counts as stale.
    pub fn idle_for(&self, issue: &Issue, now: u64) -> Option<u64> {
        if issue.column != Column::InProgress || issue.kind.is_coordinator() {
            return None;
        }
        let idle = now.saturating_sub(self.last_activity(issue)?);
        (idle >= STALE_AFTER_SECS).then_some(idle)
    }

    pub(crate) fn last_activity(&self, issue: &Issue) -> Option<u64> {
        issue.activity_at.max(self.observed_activity(issue))
    }

    /// Save each card's latest observed activity onto the card, so its idle
    /// time outlives the session and PR data it came from. A card bork has
    /// never stamped starts counting now. Saves only when activity moves by
    /// more than `ACTIVITY_SAVE_STEP_SECS`, since a busy agent reports on
    /// every tool call.
    pub fn record_activity(&mut self, now: u64) {
        // Before the first PR poll every PR looks silent; stamping then would
        // mark a card with an old PR as active now.
        if !self.live.pr_poll_done {
            return;
        }
        let mut changed = false;
        for idx in 0..self.issues.len() {
            let observed = self.observed_activity(&self.issues[idx]);
            let issue = &mut self.issues[idx];
            let Some(stored) = issue.activity_at else {
                issue.activity_at = Some(observed.unwrap_or(now));
                changed = true;
                continue;
            };
            if let Some(observed) = observed.filter(|&seen| seen > stored + ACTIVITY_SAVE_STEP_SECS)
            {
                issue.activity_at = Some(observed);
                changed = true;
            }
        }
        if changed {
            self.mark_dirty();
        }
    }

    pub(crate) fn observed_activity(&self, issue: &Issue) -> Option<u64> {
        let session = issue.session_name(&self.config.project_name);
        let agent = self
            .live
            .agent_statuses
            .get(&session)
            .map(|info| info.updated_at / 1000)
            .filter(|&secs| secs > 0);
        let pr = self
            .pr_for(issue)
            .and_then(|pr| parse_github_timestamp(&pr.updated_at));
        agent.max(pr)
    }

    /// Done cards past `done_card_ttl` that the background sweep should clear.
    /// Anything still asking for attention, running a session, coordinating
    /// other cards or picked out by hand stays.
    pub fn done_cards_to_clear(&self, now: u64) -> Vec<Issue> {
        let ttl = self.config.done_card_ttl;
        if ttl == 0 {
            return Vec::new();
        }
        self.issues
            .iter()
            .filter(|issue| {
                issue.column == Column::Done
                    && issue
                        .done_at
                        .is_some_and(|done_at| now.saturating_sub(done_at) >= ttl)
                    && !issue.kind.is_coordinator()
                    && !self.needs_you(issue)
                    && !self.is_session_alive(&issue.session_name(&self.config.project_name))
                    && !self.marked_issues.contains(&issue.id.to_lowercase())
                    && !self.worktrees_in_flight.contains(&issue.id)
                    && !self.live.done_clear_attempted.contains(&issue.id)
            })
            .cloned()
            .collect()
    }

    /// Hand the Done-worktree sweep its cards, marking each attempted. Each
    /// branch is frozen first: the git poll drops a worktree once it's
    /// removed, and the archive that follows needs the branch to record
    /// `released_worktree`.
    pub fn begin_done_worktree_release(&mut self, now: u64) -> Vec<Issue> {
        let stale = self.done_worktrees_to_release(now);
        for issue in &stale {
            self.live.done_release_attempted.insert(issue.id.clone());
            if let Some(worktree) = &issue.worktree {
                self.freeze_worktree_status(worktree);
            }
        }
        stale
    }

    /// Done cards past `done_worktree_ttl` whose PR is merged and whose
    /// worktree the background sweep should remove, keeping the card. Skips
    /// the same cards as `done_cards_to_clear`.
    pub fn done_worktrees_to_release(&self, now: u64) -> Vec<Issue> {
        let ttl = self.config.done_worktree_ttl;
        if ttl == 0 {
            return Vec::new();
        }
        self.issues
            .iter()
            .filter(|issue| {
                issue.column == Column::Done
                    && issue.worktree.is_some()
                    && issue
                        .done_at
                        .is_some_and(|done_at| now.saturating_sub(done_at) >= ttl)
                    && self
                        .pr_for(issue)
                        .is_some_and(|pr| pr.state == PrState::Merged)
                    && !self.needs_you(issue)
                    && !self.is_session_alive(&issue.session_name(&self.config.project_name))
                    && !self.marked_issues.contains(&issue.id.to_lowercase())
                    && !self.worktrees_in_flight.contains(&issue.id)
                    && !self.live.done_release_attempted.contains(&issue.id)
                    // The clear sweep, run first, removes the worktree too.
                    && !self.live.done_clear_attempted.contains(&issue.id)
            })
            .cloned()
            .collect()
    }
}
