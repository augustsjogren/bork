use crate::lanes::MISSIONS_LANE;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding, Paragraph};
use ratatui::Frame;

use crate::app::{App, CardSize, Project};
use crate::types::Column;
use crate::ui::card;
use crate::ui::styles;

const MIN_SWIMLANE_HEIGHT: u16 = 3;
/// Blank rows between a column's title and its first card.
const CARD_GAP_TOP: u16 = 1;
/// Blank columns between neighbouring board columns.
const COLUMN_GAP: u16 = 3;
/// Blank rows between stacked cards.
const CARD_GAP_Y: u16 = 1;
/// Fits the " Done " title on its rule.
const COLLAPSED_COLUMN_WIDTH: u16 = 8;

pub fn render_board(
    frame: &mut Frame,
    project: &Project,
    app: &App,
    area: Rect,
    card_size: CardSize,
    is_focused_lane: bool,
) {
    let swimlane_count = app.visible_swimlane_count();

    if swimlane_count > 1 {
        if area.height < MIN_SWIMLANE_HEIGHT {
            return;
        }
        let header_area = Rect::new(area.x, area.y, area.width, 1);
        let board_area = Rect::new(area.x, area.y + 1, area.width, area.height - 1);

        let border_color = if is_focused_lane {
            styles::ACCENT
        } else {
            Color::DarkGray
        };
        let name_style = if is_focused_lane {
            Style::default()
                .fg(styles::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let title = Span::styled(
            format!("\u{2500}\u{2500} {} ", project.display_name()),
            name_style,
        );
        // Display width, not bytes: names can hold non-ASCII characters.
        let separator = "\u{2500}".repeat(area.width.saturating_sub(title.width() as u16) as usize);
        let header_line = Line::from(vec![
            title,
            Span::styled(separator, Style::default().fg(border_color)),
        ]);
        frame.render_widget(Paragraph::new(header_line), header_area);

        render_columns(frame, project, board_area, card_size, is_focused_lane);
    } else {
        render_columns(frame, project, area, card_size, is_focused_lane);
    }
}

fn render_columns(
    frame: &mut Frame,
    project: &Project,
    area: Rect,
    card_size: CardSize,
    is_focused_lane: bool,
) {
    let lanes = project.lane_order();
    let missions_width = missions_lane_width(project, area.width);
    let done_collapsed = project.filter.done_collapsed();
    let widths = lanes.iter().map(|&lane| {
        if lane == MISSIONS_LANE {
            Constraint::Length(missions_width)
        } else if done_collapsed && lane == Column::Done.index() {
            Constraint::Length(COLLAPSED_COLUMN_WIDTH)
        } else {
            Constraint::Fill(1)
        }
    });
    let areas = Layout::horizontal(widths).spacing(COLUMN_GAP).split(area);

    for (&lane, &lane_area) in lanes.iter().zip(areas.iter()) {
        if done_collapsed && lane == Column::Done.index() {
            render_collapsed_column(frame, project, Column::Done, lane_area);
            continue;
        }
        render_column(frame, project, lane, lane_area, is_focused_lane, card_size);
    }
}

/// A collapsed column keeps its title on the rule and its card count under
/// it, so the board still says how much is in there.
fn render_collapsed_column(frame: &mut Frame, project: &Project, column: Column, area: Rect) {
    let count = project.issues_in_column(column).len();
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(styles::card_border_style(false, false, false))
        .padding(Padding::top(CARD_GAP_TOP))
        .title(Span::styled(
            format!(" {column} "),
            styles::column_header_style(false),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let count_line = Line::from(Span::styled(count.to_string(), styles::dim_style())).centered();
    frame.render_widget(Paragraph::new(count_line), inner);
}

/// Narrowest and widest the Missions lane gets.
const MISSIONS_LANE_MIN: u16 = 32;
const MISSIONS_LANE_MAX: u16 = 48;
/// Columns around a mission card's text: the card's frame and padding, and a
/// little air so the lane doesn't feel packed.
const MISSIONS_LANE_CHROME: usize = 2 + 2 + 4;

/// Mission cards hold a title and their Linear projects, so their lane is as
/// wide as the longest of those needs, within bounds and never more than a
/// fifth of the board, and the status columns get the rest.
fn missions_lane_width(project: &Project, board_width: u16) -> u16 {
    let longest = project
        .lane_issues(MISSIONS_LANE)
        .iter()
        .map(|(_, issue)| {
            let title = format!("[M] {}", card::display_title(&issue.title));
            let names: Vec<&str> = issue
                .linear_projects
                .iter()
                .map(|p| p.name.as_str())
                .collect();
            let projects = format!("\u{2261} {}", names.join(", "));
            Span::raw(title).width().max(Span::raw(projects).width())
        })
        .max()
        .unwrap_or(0);
    let wanted = u16::try_from(longest + MISSIONS_LANE_CHROME).unwrap_or(u16::MAX);
    let max = MISSIONS_LANE_MAX
        .min(board_width / 5)
        .max(MISSIONS_LANE_MIN);
    wanted.clamp(MISSIONS_LANE_MIN, max)
}

fn lane_title(lane: usize) -> String {
    match Column::from_index(lane) {
        Some(column) => column.to_string(),
        None => "Missions".to_string(),
    }
}

fn render_column(
    frame: &mut Frame,
    project: &Project,
    lane: usize,
    area: Rect,
    is_focused_lane: bool,
    card_size: CardSize,
) {
    let is_selected_col = is_focused_lane && lane == project.cursor.lane;
    let issues = project.lane_issues(lane);
    let count = issues.len();
    let selected_row = project.cursor.rows[lane];
    let contexts: Vec<card::CardContext> = issues
        .iter()
        .enumerate()
        .map(|(row, (_, issue))| {
            card_context(project, issue, is_selected_col && row == selected_row)
        })
        .collect();
    // Mission cards stack without a gap: their coloured frames already keep
    // them apart, and a gap under a one-line card is mostly air.
    let gap = if lane == MISSIONS_LANE { 0 } else { CARD_GAP_Y };
    // Each card's height counts the gap below it, so the viewport leaves room
    // for the gaps between the cards it shows.
    let heights: Vec<u16> = contexts
        .iter()
        .map(|ctx| card::card_height(ctx, card_size) + gap)
        .collect();

    let border_style = styles::card_border_style(is_selected_col, false, false);
    let title_style = styles::column_header_style(is_selected_col);
    let title = Line::from(vec![
        Span::styled(format!(" {} ", lane_title(lane)), title_style),
        Span::styled(format!("{count} "), styles::dim_style()),
    ]);

    // A column is its title on a rule, not a frame: the cards carry frames of
    // their own, and boxes inside boxes made the board busy.
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(border_style)
        .padding(Padding::top(CARD_GAP_TOP))
        .title(title);

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 || count == 0 {
        if count == 0 {
            let empty_msg = Line::from(Span::styled(
                "no issues",
                styles::dim_style().add_modifier(Modifier::ITALIC),
            ));
            let mut placeholder = Paragraph::new(empty_msg);
            let mut area = inner;
            if is_selected_col {
                // The column rule alone is easy to miss, so the cursor gets a
                // card to sit on, framed like a selected card.
                placeholder = placeholder.block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(styles::card_border_style(true, false, false))
                        .padding(Padding::horizontal(1)),
                );
                area.height = area.height.min(3);
            }
            frame.render_widget(placeholder, area);
        }
        return;
    }

    if heights.iter().all(|&card_h| card_h > inner.height) {
        return;
    }

    let review_boundary = issues
        .iter()
        .position(|(_, issue)| issue.is_review_import());
    let (viewport_start, viewport_end) =
        compute_viewport(selected_row, &heights, inner.height, review_boundary);

    let has_above = viewport_start > 0;
    let has_below = viewport_end < count;

    let mut y_offset = 0u16;

    if has_above {
        let indicator = Line::from(Span::styled(
            format!("  {} more above", viewport_start),
            styles::dim_style(),
        ));
        let indicator_area = Rect::new(inner.x, inner.y, inner.width, 1);
        frame.render_widget(Paragraph::new(indicator), indicator_area);
        y_offset += 1;
    }

    // Own work sorts above review-imported cards (`column_order`); a
    // one-row rule marks the boundary. `compute_viewport` already reserved
    // room for it against the overflow guard below when it could.
    let review_divider_before =
        review_boundary.filter(|&boundary| boundary > viewport_start && boundary < viewport_end);

    let mut cards_above = 0u16;
    // The first row below the last card drawn, gap included.
    let mut below_cards = inner.y + y_offset;
    for (visible_idx, ctx) in contexts[viewport_start..viewport_end].iter().enumerate() {
        let absolute_idx = viewport_start + visible_idx;
        let card_h = heights[absolute_idx];
        let divider_rows: u16 = match review_divider_before {
            Some(boundary) if absolute_idx >= boundary => 1,
            _ => 0,
        };
        let card_y = inner.y + y_offset + cards_above + divider_rows;
        cards_above += card_h;
        if card_y + card_h > inner.y + inner.height {
            break;
        }

        if review_divider_before == Some(absolute_idx) {
            let label = " reviews ";
            let side = (inner.width as usize).saturating_sub(label.len()) / 2;
            let rule = "\u{2500}".repeat(side);
            let divider = Line::from(Span::styled(
                format!("{rule}{label}{rule}"),
                styles::dim_style(),
            ));
            frame.render_widget(
                Paragraph::new(divider),
                Rect::new(inner.x, card_y - 1, inner.width, 1),
            );
        }

        let card_area = Rect::new(inner.x, card_y, inner.width, card_h - gap);
        card::render_card(frame, ctx, card_area, card_size);
        below_cards = card_y + card_h;
    }

    if has_below {
        let remaining = count - viewport_end;
        // Right under the last card, a gap below it, rather than at the
        // column's foot where a short last card leaves it stranded.
        let indicator_y = below_cards.min(inner.y + inner.height - 1);
        let indicator = Line::from(Span::styled(
            format!("  {} more below", remaining),
            styles::dim_style(),
        ));
        let indicator_area = Rect::new(inner.x, indicator_y, inner.width, 1);
        frame.render_widget(Paragraph::new(indicator), indicator_area);
    }
}

fn card_context<'a>(
    project: &'a Project,
    issue: &'a crate::types::Issue,
    selected: bool,
) -> card::CardContext<'a> {
    card::CardContext {
        issue,
        selected,
        marked: project.marked_issues.contains(&issue.id.to_lowercase()),
        session_alive: project.is_session_alive(&issue.session_name(&project.config.project_name)),
        agent_status: project.resolved_agent_status(issue),
        activity: project.resolved_activity(issue),
        git_status: project.worktree_status_for(issue),
        pr: project.pr_for(issue),
        project,
        ports: project.listening_ports_for(issue),
    }
}

/// Compute the `[start, end)` window of cards to render, keeping
/// `selected_row` visible. `heights` holds every card's height in column
/// order.
///
/// The first window is the most cards ending at `selected_row` that fit,
/// extended downward while whole cards still fit, which ignores any
/// leftover slack rows. Two things can each need one more row than that
/// leaves: the "N more above" indicator whenever the window doesn't start
/// at row 0, and a review-divider row falling inside the window. When there
/// truly isn't slack to absorb either, the window drops its top card to
/// free a card's height — always more than the single row either one needs.
/// Skipped when `selected_row` is the only row in the window: keeping the
/// selection visible outranks both.
fn compute_viewport(
    selected_row: usize,
    heights: &[u16],
    inner_height: u16,
    review_boundary: Option<usize>,
) -> (usize, usize) {
    let count = heights.len();
    let selected_row = selected_row.min(count.saturating_sub(1));
    let rows = |start: usize, end: usize| heights[start..end].iter().sum::<u16>();

    let mut start = (0..selected_row)
        .find(|&start| rows(start, selected_row + 1) <= inner_height)
        .unwrap_or(selected_row);
    let mut end = selected_row + 1;
    while end < count && rows(start, end + 1) <= inner_height {
        end += 1;
    }

    // The window must leave a row for the "more above" indicator whenever it
    // doesn't start at row 0, and another for the review divider whenever one
    // falls inside it — both at once cost two rows, not one, so the budget
    // below has to add them rather than check each in isolation. Loops
    // because shifting `start` can both satisfy the current shortfall and
    // change whether the divider still falls inside the window.
    loop {
        let has_above = start > 0;
        let divider_crossed = review_boundary.is_some_and(|b| b > start && b < end);
        let extra_rows = u16::from(has_above) + u16::from(divider_crossed);
        let rows_needed = rows(start, end) + extra_rows;

        if rows_needed <= inner_height || start >= selected_row {
            break;
        }
        start += 1;
    }

    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_app, test_issue_titled};

    fn missions_board(titles: &[&str]) -> Project {
        use crate::config::{AppConfig, AppState};
        use crate::types::{AgentKind, Issue, IssueKind};
        let issues = titles
            .iter()
            .enumerate()
            .map(|(index, title)| Issue {
                kind: IssueKind::Mission,
                ..Issue::new(
                    format!("bork-{index}"),
                    *title,
                    Column::InProgress,
                    AgentKind::Claude,
                )
            })
            .collect();
        Project::new(
            AppConfig {
                project_name: "test".into(),
                project_root: "/tmp/bork-board-test".into(),
                missions_column: true,
                ..Default::default()
            },
            AppState {
                issues,
                ..Default::default()
            },
        )
    }

    #[test]
    fn missions_lane_fits_its_longest_title_within_bounds() {
        let short = missions_board(&["Triage"]);
        let medium = missions_board(&["Triage", "Search index migration"]);
        let long = missions_board(&["A mission title that goes on for far too long to fit"]);

        assert_eq!(missions_lane_width(&short, 240), MISSIONS_LANE_MIN);
        assert_eq!(
            missions_lane_width(&medium, 240),
            ("[M] Search index migration".len() + MISSIONS_LANE_CHROME) as u16
        );
        assert_eq!(missions_lane_width(&long, 260), MISSIONS_LANE_MAX);
        assert_eq!(missions_lane_width(&long, 200), 40, "a fifth of the board");
        assert_eq!(
            missions_lane_width(&long, 100),
            MISSIONS_LANE_MIN,
            "never below the minimum"
        );
    }

    #[test]
    fn viewport_no_divider_shrinks_for_the_above_indicator_row() {
        // 10 issues, 4-card window, scrolled to the last row, zero slack
        // (28 == 4 * 7): the naive window leaves no room for the "more
        // above" indicator, so it drops to 3 cards to free one.
        let (start, end) = compute_viewport(9, &[7; 10], 28, None);
        assert_eq!((start, end), (7, 10));
    }

    #[test]
    fn viewport_divider_and_above_indicator_both_cost_a_row() {
        // inner_height has one row of slack beyond max_cards * card_h (29 vs
        // 28), but the above-indicator and the divider both fall inside this
        // window, so together they need two extra rows, not one. One row of
        // slack isn't enough: the window must still shrink.
        let (start, end) = compute_viewport(9, &[7; 10], 29, Some(7));
        assert_eq!((start, end), (7, 10));
    }

    #[test]
    fn viewport_divider_without_slack_shrinks_to_keep_selection_visible() {
        // No slack (inner_height == max_cards * card_h exactly): the divider
        // crossing the window must shrink it by one card from the top.
        let (start, end) = compute_viewport(9, &[7; 10], 28, Some(7));
        assert_eq!((start, end), (7, 10));
        assert!(end > 9); // selection (row 9) still inside [start, end)
    }

    #[test]
    fn viewport_divider_outside_window_still_shrinks_for_the_above_indicator() {
        // Boundary sits above the visible window entirely (already scrolled
        // past it), so it draws no divider row here — but zero slack still
        // forces the above-indicator shrink independent of the divider.
        let (start, end) = compute_viewport(9, &[7; 10], 28, Some(2));
        assert_eq!((start, end), (7, 10));
    }

    #[test]
    fn viewport_selection_is_top_row_keeps_it_over_divider() {
        // The selected card is the window's own top row (row 0 of a fully
        // shown 5-card list): dropping the top card to fit the divider would
        // evict the selection itself, so the shrink is skipped even though
        // the divider technically overflows (4 * 7 + 1 = 29 > 28).
        let (start, end) = compute_viewport(0, &[7; 4], 28, Some(2));
        assert_eq!((start, end), (0, 4));
    }

    #[test]
    fn viewport_no_scroll_needed_ignores_divider_with_slack() {
        // Everything fits already (count < max_cards): a divider mid-list
        // must not artificially hide the first card.
        let (start, end) = compute_viewport(4, &[7; 5], 70, Some(2));
        assert_eq!((start, end), (0, 5));
    }

    #[test]
    fn short_mission_cards_leave_room_for_more_cards() {
        // Three 4-row missions and five 7-row cards in 40 rows: 12 + 4 * 7
        // = 40, so the first seven cards fit where uniform 7-row cards
        // would show five.
        let heights = [4, 4, 4, 7, 7, 7, 7, 7];
        assert_eq!(compute_viewport(0, &heights, 40, None), (0, 7));
    }

    #[test]
    fn scrolling_past_short_cards_keeps_the_selection_in_view() {
        // Selecting the last card: 1 above-indicator row + 4 * 7 = 29 fits
        // in 30, while a fifth card above (a mission, 4 rows) would need 33.
        let heights = [4, 4, 4, 7, 7, 7, 7, 7];
        let (start, end) = compute_viewport(7, &heights, 30, None);
        assert_eq!((start, end), (4, 8));
    }

    /// Mirrors `render_column`'s per-card row math to prove the selected
    /// card's `card_y + card_h` always stays within `inner_height`. Before
    /// the above-indicator fix, scrolling to the last card in a zero-slack
    /// column computed a window whose bottom card overflowed and was
    /// silently skipped by the render loop's overflow guard — the
    /// selection simply never appeared.
    #[test]
    fn selected_card_row_never_overflows_inner_height() {
        let (card_h, inner_height) = (7u16, 28u16);
        let (start, end) = compute_viewport(9, &[card_h; 10], inner_height, None);
        let has_above = start > 0;
        let y_offset = if has_above { 1 } else { 0 };
        let selected_visible_idx = (9 - start) as u16;
        let card_y = y_offset + selected_visible_idx * card_h;
        assert!(end > 9, "selection must stay inside the rendered window");
        assert!(
            card_y + card_h <= inner_height,
            "selected card at row {card_y} (height {card_h}) overflows inner_height {inner_height}"
        );
    }

    /// Same overflow check as above, but with a review divider also crossing
    /// the window. Before the cumulative-budget fix, the above-indicator and
    /// divider checks each independently approved a 1-row-slack window,
    /// leaving only enough room for one of the two, so the selected card's
    /// row math overflowed `inner_height` and the render loop's guard
    /// silently dropped it.
    #[test]
    fn selected_card_row_never_overflows_inner_height_with_divider() {
        let (card_h, inner_height) = (7u16, 29u16);
        let boundary = 7;
        let (start, end) = compute_viewport(9, &[card_h; 10], inner_height, Some(boundary));
        let has_above = start > 0;
        let divider_crossed = boundary > start && boundary < end;
        let y_offset = u16::from(has_above) + u16::from(divider_crossed);
        let selected_visible_idx = (9 - start) as u16;
        let card_y = y_offset + selected_visible_idx * card_h;
        assert!(end > 9, "selection must stay inside the rendered window");
        assert!(
            card_y + card_h <= inner_height,
            "selected card at row {card_y} (height {card_h}) overflows inner_height {inner_height}"
        );
    }

    fn board_text(app: &App) -> String {
        crate::ui::test_screen(120, 12, |frame| {
            render_board(
                frame,
                app.project(),
                app,
                frame.area(),
                CardSize::Medium,
                true,
            )
        })
        .join("\n")
    }

    fn app_with_done_issue() -> App {
        test_app(vec![test_issue_titled(
            "bork-1",
            "Shipped thing",
            Column::Done,
        )])
    }

    #[test]
    fn collapsed_done_hides_its_cards() {
        let mut app = app_with_done_issue();
        assert!(board_text(&app).contains("Shipped thing"));

        app.toggle_collapse_done();

        let text = board_text(&app);
        assert!(!text.contains("Shipped thing"));
        assert!(text.contains(" Done "));
    }

    #[test]
    fn search_shows_cards_in_collapsed_done() {
        let mut app = app_with_done_issue();
        app.toggle_collapse_done();

        app.set_search_query("shipped");

        assert!(board_text(&app).contains("Shipped thing"));
    }
}
