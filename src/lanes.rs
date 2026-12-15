//! The board's lanes, left to right: an optional Missions lane and the status
//! columns. A status column's lane index is its
//! `Column::index()`; the Missions lane sits past them at `MISSIONS_LANE`, so
//! code that maps the selected lane to a `Column` treats it as no column.

use crate::app::{Project, Search};
use crate::types::{Column, Issue, IssueKind};

pub const MISSIONS_LANE: usize = 4;
pub const LANE_COUNT: usize = 5;

/// An open mission, which the Missions lane lifts out of its status column.
pub fn in_missions_lane(issue: &Issue) -> bool {
    issue.kind == IssueKind::Mission && issue.column != Column::Done
}

/// Stable partition: missions first, then own work, then review-imported
/// cards, each group in board order with the cards that need you on top. The
/// board draws the review boundary.
pub(crate) fn column_order(
    mut items: Vec<(usize, &Issue)>,
    is_stale: impl Fn(&Issue) -> bool,
    needs_you: impl Fn(&Issue) -> bool,
) -> Vec<(usize, &Issue)> {
    items.sort_by_key(|(_, issue)| column_group(issue, is_stale(issue), needs_you(issue)));
    items
}

pub(crate) fn column_group(
    issue: &Issue,
    stale: bool,
    needs_you: bool,
) -> (bool, bool, bool, bool) {
    (
        issue.kind != IssueKind::Mission,
        stale,
        issue.is_review_import(),
        !needs_you,
    )
}

impl Project {
    pub fn lane_order(&self) -> Vec<usize> {
        let mut lanes = Vec::with_capacity(LANE_COUNT);
        if self.config.missions_column {
            lanes.push(MISSIONS_LANE);
        }
        lanes.extend(Column::ALL.into_iter().map(Column::index));
        lanes
    }

    /// The cards the board shows in `lane`, top to bottom.
    pub fn lane_issues(&self, lane: usize) -> Vec<(usize, &Issue)> {
        self.lane_cards(lane, Search::Applied)
    }

    pub(crate) fn lane_cards(&self, lane: usize, search: Search) -> Vec<(usize, &Issue)> {
        if let Some(column) = Column::from_index(lane) {
            return self.cards_in(column, search);
        }
        if lane != MISSIONS_LANE || !self.config.missions_column {
            return Vec::new();
        }
        self.issues_where(search, in_missions_lane)
    }

    /// The visible lane `step` places from `lane`, if there is one. A
    /// collapsed Done can't be entered.
    pub fn neighbour_lane(&self, lane: usize, step: isize) -> Option<usize> {
        let order = self.lane_order();
        let position = order.iter().position(|&visible| visible == lane)?;
        order
            .get(position.checked_add_signed(step)?)
            .copied()
            .filter(|&next| next != Column::Done.index() || !self.filter.done_collapsed())
    }

    /// Keep the cursor on a lane the board shows: turning the Missions lane
    /// off while it is selected moves it to To Do.
    pub(crate) fn keep_selected_lane_visible(&mut self) {
        if !self.lane_order().contains(&self.cursor.lane) {
            self.cursor.lane = Column::Todo.index();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, AppState};
    use crate::types::AgentKind;

    fn card(id: &str, column: Column, kind: IssueKind) -> Issue {
        Issue {
            kind,
            ..Issue::new(id, format!("Card {id}"), column, AgentKind::Claude)
        }
    }

    fn board(missions_column: bool) -> Project {
        Project::new(
            AppConfig {
                project_name: "test".into(),
                project_root: "/tmp/bork-lanes-test".into(),
                missions_column,
                ..Default::default()
            },
            AppState {
                issues: vec![
                    card("bork-1", Column::InProgress, IssueKind::Mission),
                    card("bork-2", Column::InProgress, IssueKind::Agentic),
                    card("bork-3", Column::Done, IssueKind::Mission),
                    card("bork-4", Column::Done, IssueKind::Agentic),
                ],
                ..Default::default()
            },
        )
    }

    fn ids(project: &Project, lane: usize) -> Vec<String> {
        project
            .lane_issues(lane)
            .into_iter()
            .map(|(_, issue)| issue.id.clone())
            .collect()
    }

    #[test]
    fn the_default_board_keeps_the_four_status_columns() {
        let project = board(false);

        assert_eq!(project.lane_order(), [0, 1, 2, 3]);
        assert_eq!(ids(&project, 1), ["bork-1", "bork-2"]);
        assert!(ids(&project, MISSIONS_LANE).is_empty());
    }

    #[test]
    fn the_missions_lane_lifts_open_missions_out_of_their_columns() {
        let project = board(true);

        assert_eq!(project.lane_order(), [MISSIONS_LANE, 0, 1, 2, 3]);
        assert_eq!(ids(&project, MISSIONS_LANE), ["bork-1"]);
        assert_eq!(ids(&project, 1), ["bork-2"]);
        assert_eq!(ids(&project, 3), ["bork-3", "bork-4"]);
    }

    #[test]
    fn moving_sideways_walks_the_visible_lanes() {
        let mut project = board(true);
        project.filter.collapse_done = true;
        project.cursor.lane = Column::Todo.index();

        project.jump_column_left();
        assert_eq!(project.cursor.lane, MISSIONS_LANE);
        assert_eq!(
            project.selected_issue().map(|issue| issue.id.as_str()),
            Some("bork-1")
        );

        project.cursor.lane = Column::CodeReview.index();
        project.jump_column_right();
        assert_eq!(project.cursor.lane, Column::CodeReview.index());
    }
}
