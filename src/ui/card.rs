use std::borrow::Cow;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding, Paragraph};
use ratatui::Frame;

use crate::app::{CardSize, Project};
use crate::attention::Attention;
use crate::types::{
    AgentStatus, ChecksStatus, Column, GithubStackPullRequest, Issue, IssueKind, MergeBlocker,
    MergeQueueState, PrState, PrStatus, ReviewDecision, WorktreeStatus,
};
use crate::ui::styles;

/// Rows a card spends on its frame.
const FRAME_ROWS: u16 = 2;

pub struct CardContext<'a> {
    pub issue: &'a Issue,
    pub selected: bool,
    pub marked: bool,
    pub session_alive: bool,
    pub agent_status: AgentStatus,
    pub activity: Option<&'a str>,
    pub git_status: Option<&'a WorktreeStatus>,
    pub pr: Option<&'a PrStatus>,
    pub project: &'a Project,
    pub ports: Option<&'a Vec<u16>>,
}

/// A card is as tall as what it has to say: its title, plus a status row,
/// PR problem rows and a chip row only when there is something to put there.
pub fn card_height(ctx: &CardContext, card_size: CardSize) -> u16 {
    let has_status = status_spans(ctx).is_some();
    let has_chips = has_footer_chips(ctx);
    if ctx.issue.kind == IssueKind::Mission {
        return FRAME_ROWS + 1 + u16::from(has_status || has_chips);
    }
    let problem_rows = pr_view(ctx, usize::MAX, card_size).problems.len() as u16;
    FRAME_ROWS + 1 + u16::from(has_status) + problem_rows + u16::from(has_chips)
}

pub fn render_card(frame: &mut Frame, ctx: &CardContext, area: Rect, card_size: CardSize) {
    if area.width < 10 || area.height < 3 {
        return;
    }

    // A mission's frame takes its colour, the key to its members' tags.
    let mission_frame = (ctx.issue.kind == IssueKind::Mission)
        .then(|| card_mission_color(ctx))
        .flatten();
    let border_style = match mission_frame {
        Some(color) if !ctx.selected && !ctx.marked => Style::default().fg(color),
        _ if ctx.issue.kind.is_coordinator() => {
            styles::card_border_style(ctx.selected, ctx.marked, true)
        }
        _ => styles::card_border_style(ctx.selected, ctx.marked, false),
    };
    let title_style = styles::card_title_style(ctx.selected);

    let heading = card_heading(ctx.issue);
    let id_text = if ctx.marked {
        format!(" [x] {heading} ")
    } else {
        format!(" {heading} ")
    };
    // A running session is marked before the id, so a card whose agent sits
    // idle still reads as open without spending a row on it.
    let session_mark = ctx
        .session_alive
        .then(|| Span::styled(" \u{25b6}", styles::session_alive_style()));
    let mark_width = session_mark.as_ref().map_or(0, Span::width);
    let id_room = |label: &str| {
        (area.width as usize).saturating_sub(Span::raw(label).width() + mark_width + 3)
    };
    // The full mission badge only when the id still fits beside it; narrow
    // cards get the sidebar's mission glyph so the id isn't truncated.
    let (type_label, type_style) = match ctx.issue.kind {
        IssueKind::Orchestrator => ("· orch ", styles::orchestrator_badge_style()),
        IssueKind::Mission if id_room("· mission ") >= Span::raw(id_text.as_str()).width() => {
            ("· mission ", styles::orchestrator_badge_style())
        }
        IssueKind::Mission => ("· ◆ ", styles::orchestrator_badge_style()),
        IssueKind::NonAgentic => ("· todo ", styles::dim_style()),
        IssueKind::Cloud => ("· cloud ", styles::cloud_badge_style()),
        IssueKind::Agentic if ctx.issue.launch_queued => ("· queued ", styles::dim_style()),
        IssueKind::Agentic => ("", title_style),
    };
    let id_text = styles::truncate(&id_text, id_room(type_label));
    // The cursor's heading is drawn in reverse video so the selected card is
    // found at a glance, without a background colour the ANSI 16 palette
    // can't pick safely for both light and dark themes.
    let heading_style = if ctx.selected {
        title_style.add_modifier(Modifier::REVERSED)
    } else {
        title_style
    };
    let mut title: Vec<Span<'static>> = session_mark.into_iter().collect();
    title.extend(highlight_spans(
        &id_text,
        ctx.project.filter.query(),
        heading_style,
    ));
    if !type_label.is_empty() {
        title.push(Span::styled(type_label, type_style));
    }
    let title_width: usize = title.iter().map(Span::width).sum();
    // Every card has the same rounded frame: the cursor is told by its colour
    // and reversed heading, a mission by its colour, badge and `[M]`.
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .padding(Padding::horizontal(1))
        .title(Line::from(title));
    // Corners and a blank on each side of every border label.
    let border_room = (area.width as usize).saturating_sub(4);
    if let Some(tag) = mission_tag(ctx, border_room.saturating_sub(title_width + 1)) {
        block = block.title(Line::from(tag).right_aligned());
    }
    let right = bottom_indicators(ctx, border_room);
    let right_width: usize = right.iter().map(Span::width).sum();
    if ctx.issue.kind != IssueKind::Mission {
        let left_room = border_room.saturating_sub(right_width + usize::from(right_width > 0));
        let summary = pr_view(ctx, left_room, card_size).summary;
        if !summary.is_empty() {
            block = block.title_bottom(Line::from(padded(summary)));
        }
    }
    if !right.is_empty() {
        block = block.title_bottom(Line::from(padded(right)).right_aligned());
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if let Some(color) = needs_you_color(ctx) {
        paint_needs_you_bar(frame, area, color);
    }

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let max_width = inner.width as usize;
    let mut lines = vec![card_title_line(ctx, max_width, title_style)];
    if ctx.issue.kind == IssueKind::Mission {
        let mut row = status_spans(ctx).unwrap_or_default();
        if has_footer_chips(ctx) {
            if !row.is_empty() {
                row.push(Span::raw(" "));
            }
            let used = row.iter().map(Span::width).sum::<usize>();
            row.extend(footer_chips(ctx, max_width.saturating_sub(used)));
        }
        if !row.is_empty() {
            lines.push(Line::from(row));
        }
    } else {
        if let Some(status) = status_spans(ctx) {
            lines.push(Line::from(fit_spans(status, max_width)));
        }
        lines.extend(pr_view(ctx, max_width, card_size).problems);
        if has_footer_chips(ctx) {
            lines.push(Line::from(footer_chips(ctx, max_width)));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// A border label with a blank on each side, so it doesn't run into the
/// border's line.
fn padded(mut spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    spans.insert(0, Span::raw(" "));
    spans.push(Span::raw(" "));
    spans
}

/// Keep the spans that fit in `max_width` columns, cutting the first one
/// that doesn't when enough of it would still read, and dropping the rest.
fn fit_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Span<'static>> {
    let mut fitted = Vec::with_capacity(spans.len());
    let mut used = 0;
    for span in spans {
        let width = span.width();
        if used + width <= max_width {
            used += width;
            fitted.push(span);
            continue;
        }
        let room = max_width - used;
        if room >= 4 {
            let text = styles::truncate_to_width(&span.content, room);
            fitted.push(Span::styled(text, span.style));
        }
        break;
    }
    fitted
}

/// The card's left edge becomes a solid bar in the colour of what it needs
/// from you, so those cards stand out from across the board.
fn paint_needs_you_bar(frame: &mut Frame, area: Rect, color: Color) {
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        buffer[(area.x, y)]
            .set_symbol("\u{258c}")
            .set_style(Style::default().fg(color));
    }
}

fn needs_you_color(ctx: &CardContext) -> Option<Color> {
    if !ctx.project.needs_you(ctx.issue) {
        return None;
    }
    let attention = ctx
        .project
        .attention_for(ctx.issue)
        .filter(|attention| attention.needs_you());
    // Three meanings only, so the bar never borrows a mission's or the
    // cursor's colour: something broke, something is ready, or something
    // waits on you (comments, when there is no attention state).
    Some(match attention {
        Some(
            Attention::ChecksFailing
            | Attention::ChangesRequested
            | Attention::ChecksAndChanges
            | Attention::AgentError
            | Attention::Queue(MergeQueueState::Failed),
        ) => Color::Red,
        Some(Attention::ReadyToMerge) => Color::Green,
        _ => Color::Yellow,
    })
}

/// The card's title row. A mission's title leads with `[M]`.
fn card_title_line(ctx: &CardContext, max_width: usize, title_style: Style) -> Line<'static> {
    const MISSION_MARK: &str = "[M] ";
    let title_style = title_style.add_modifier(Modifier::BOLD);
    let title = display_title(&ctx.issue.title);
    if ctx.issue.kind != IssueKind::Mission {
        let title_text = styles::truncate(&title, max_width);
        return Line::from(highlight_spans(
            &title_text,
            ctx.project.filter.query(),
            title_style,
        ));
    }

    let mark_style = card_mission_color(ctx)
        .map_or_else(styles::orchestrator_badge_style, |color| {
            Style::default().fg(color)
        });
    let mark_width = Span::raw(MISSION_MARK).width();
    let title_text = styles::truncate(&title, max_width.saturating_sub(mark_width));
    let mut spans = vec![Span::styled(MISSION_MARK, mark_style)];
    spans.extend(highlight_spans(
        &title_text,
        ctx.project.filter.query(),
        title_style,
    ));
    Line::from(spans)
}

/// Splits `text` into spans, highlighting the first case-insensitive match of
/// `query` with the search highlight style. Non-matching portions use `base_style`.
pub fn highlight_spans(text: &str, query: &str, base_style: Style) -> Vec<Span<'static>> {
    if query.is_empty() {
        return vec![Span::styled(text.to_string(), base_style)];
    }

    let text_lower = text.to_lowercase();
    let query_lower = query.to_lowercase();

    let Some(start) = text_lower.find(&query_lower) else {
        return vec![Span::styled(text.to_string(), base_style)];
    };

    let end = start + query_lower.len();
    let highlight_style = styles::search_highlight_style();

    let mut spans = Vec::with_capacity(3);
    if start > 0 {
        spans.push(Span::styled(text[..start].to_string(), base_style));
    }
    spans.push(Span::styled(text[start..end].to_string(), highlight_style));
    if end < text.len() {
        spans.push(Span::styled(text[end..].to_string(), base_style));
    }
    spans
}

fn link_badge(issue: &Issue) -> Option<Span<'static>> {
    if !issue.has_links() {
        return None;
    }
    Some(Span::styled(
        format!("\u{221e}{}", issue.linked_issues.len()),
        Style::default().fg(Color::Cyan),
    ))
}

fn roll_up_spans(hidden: usize, need_you: usize, room: usize) -> Vec<Span<'static>> {
    let styled = |count: String, attention: String| {
        let mut spans = vec![Span::styled(count, Style::default().fg(Color::Cyan))];
        if need_you > 0 {
            spans.push(Span::styled(
                attention,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        spans
    };
    let in_words = styled(
        format!("\u{25b8} {hidden} hidden"),
        format!(", {need_you} need you"),
    );
    if in_words.iter().map(Span::width).sum::<usize>() <= room {
        return in_words;
    }
    styled(format!("\u{25b8}{hidden}"), format!(" !{need_you}"))
}

/// What the agent is doing and what the card asks of you, or `None` when
/// there is no news: a stopped or idle agent and a quiet PR say nothing.
fn status_spans(ctx: &CardContext) -> Option<Vec<Span<'static>>> {
    let mut spans = Vec::new();
    if ctx.issue.kind != IssueKind::NonAgentic && ctx.agent_status == AgentStatus::Busy {
        let label = ctx
            .activity
            .filter(|activity| !activity.is_empty())
            .unwrap_or("working");
        spans.push(Span::styled(
            ctx.agent_status.symbol(),
            Style::default().fg(styles::agent_status_color(&ctx.agent_status)),
        ));
        spans.push(Span::styled(format!(" {label}"), styles::dim_style()));
    }
    if let Some(attention) = ctx
        .project
        .attention_for(ctx.issue)
        .filter(|attention| !shown_with_the_prs(*attention))
    {
        let (badge, color) = styles::attention_badge(attention);
        // A blocked agent says what it waits for: a permission, an approval
        // or an answer.
        let text = match attention {
            Attention::AgentBlocked => format!("\u{2691} {}", ctx.agent_status),
            _ => badge.to_string(),
        };
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles::dim_style()));
        }
        spans.push(Span::styled(
            text,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    (!spans.is_empty()).then_some(spans)
}

/// PR states the bottom border and the PR problem rows already spell out.
fn shown_with_the_prs(attention: Attention) -> bool {
    matches!(
        attention,
        Attention::ChecksFailing
            | Attention::ChangesRequested
            | Attention::ChecksAndChanges
            | Attention::NeedsRebase
            | Attention::Queue(MergeQueueState::Failed)
    )
}
/// Least room a Linear id or project chip is shown in, cut as needed.
const MIN_CHIP_WIDTH: usize = 3;

/// Room for the glyph and a few readable characters; narrower than this the
/// chip is dropped rather than shown as a stub.
const MIN_MISSION_CHIP_WIDTH: usize = 8;

/// Append a footer chip cut to the columns left of `room`, or nothing when
/// fewer than `min_width` are left. Chip text is free text (project and
/// mission titles), so it is cut by terminal width.
fn push_chip(
    left: &mut Vec<Span<'static>>,
    text: String,
    style: Style,
    min_width: usize,
    room: usize,
) {
    let used = left.iter().map(Span::width).sum::<usize>();
    let Some(available) = room
        .checked_sub(used)
        .filter(|available| *available >= min_width)
    else {
        return;
    };
    left.push(Span::styled(
        styles::truncate_to_width(&text, available),
        style,
    ));
    left.push(Span::raw(" "));
}

/// The card's open mission. A mission in Done is left out, as in the sidebar.
fn card_mission<'a>(ctx: &CardContext<'a>) -> Option<&'a Issue> {
    let mission = crate::ops::mission_of(&ctx.project.issues, ctx.issue)?;
    (mission.column != Column::Done).then_some(mission)
}

/// The colour of the mission a card shows: its own for a mission card, its
/// mission's for a member.
fn card_mission_color(ctx: &CardContext) -> Option<Color> {
    let mission_id = if ctx.issue.kind == IssueKind::Mission {
        &ctx.issue.id
    } else {
        &card_mission(ctx)?.id
    };
    let index = ctx
        .project
        .open_missions()
        .position(|mission| &mission.id == mission_id)?;
    Some(styles::mission_color(index))
}

/// `◆ <mission>` for the top border's right end, in the mission's colour, cut
/// to `room` columns. Too narrow for a readable name, the glyph alone still
/// marks the card as a member, its colour naming the mission.
fn mission_tag(ctx: &CardContext, room: usize) -> Option<Vec<Span<'static>>> {
    if ctx.issue.kind == IssueKind::Mission {
        return None;
    }
    let mission = card_mission(ctx)?;
    // The blanks either side of the tag.
    let room = room.checked_sub(2).filter(|room| *room > 0)?;
    let color = card_mission_color(ctx).unwrap_or(Color::Magenta);
    let mut tag = vec![Span::styled("\u{25c6}", Style::default().fg(color))];
    // The name is context, not news: dim, and never longer than a short label.
    let name_room = room.min(MISSION_TAG_MAX_WIDTH).saturating_sub(2);
    if room >= MIN_MISSION_CHIP_WIDTH {
        tag.push(Span::styled(
            format!(" {}", styles::truncate_to_width(&mission.title, name_room)),
            styles::dim_style(),
        ));
    }
    Some(padded(tag))
}

/// Widest a mission tag gets, glyph included.
const MISSION_TAG_MAX_WIDTH: usize = 20;
fn comments_badge(count: u32) -> Option<Span<'static>> {
    if count == 0 {
        return None;
    }
    Some(Span::styled(
        format!("\u{270e}{count}"),
        Style::default().fg(Color::Yellow),
    ))
}

/// The card's border label: its Linear ticket when it has one, since that is
/// the id used everywhere else, and the board id otherwise.
pub(crate) fn card_heading(issue: &Issue) -> String {
    match issue.linear_identifiers().split_first() {
        Some((first, [])) => first.to_string(),
        Some((first, rest)) => format!("{first} +{}", rest.len()),
        None => issue.id.clone(),
    }
}

/// The title without a leading `[TICKET]` and conventional-commit type, which
/// PR-derived titles carry and the heading already covers. A stripped title
/// starts with a capital so it reads like a hand-written one.
pub(crate) fn display_title(title: &str) -> Cow<'_, str> {
    let title = title.trim_start();
    let without_ticket = strip_ticket_prefix(title).unwrap_or(title);
    match strip_commit_type(without_ticket) {
        Some(rest) => Cow::Owned(capitalize_first(rest)),
        None if without_ticket.len() < title.len() => Cow::Owned(capitalize_first(without_ticket)),
        None => Cow::Borrowed(title),
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn strip_ticket_prefix(title: &str) -> Option<&str> {
    let (inside, rest) = title.strip_prefix('[')?.split_once(']')?;
    crate::types::LinearIdentifier::parse(inside.trim())?;
    Some(rest.trim_start())
}

fn strip_commit_type(title: &str) -> Option<&str> {
    let (head, rest) = title.split_once(": ")?;
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        Some((kind, scope)) => {
            scope
                .strip_suffix(')')
                .filter(|scope| !scope.contains(['(', ')']))?;
            kind
        }
        None => head,
    };
    let is_type = !kind.is_empty() && kind.chars().all(|c| c.is_ascii_lowercase());
    let rest = rest.trim_start();
    (is_type && !rest.is_empty()).then_some(rest)
}

fn has_footer_chips(ctx: &CardContext) -> bool {
    let issue = ctx.issue;
    issue.linear_identifiers().len() > 1
        || ctx.project.roll_up_summary(issue).is_some()
        || !issue.linear_projects.is_empty()
        || !issue.github_issue_links.is_empty()
}

/// The chip row: a roll-up's hidden count, extra Linear tickets, Linear
/// projects and GitHub issues, cut to `room`.
fn footer_chips(ctx: &CardContext, room: usize) -> Vec<Span<'static>> {
    let issue = ctx.issue;
    let mut left = Vec::new();
    if let Some((hidden, need_you)) = ctx.project.roll_up_summary(issue) {
        left.extend(roll_up_spans(hidden, need_you, room));
        left.push(Span::raw(" "));
    }
    let linear_style = Style::default().fg(Color::Blue);
    let tickets = issue.linear_identifiers();
    let extra_tickets = tickets.get(1..).unwrap_or_default();
    if !extra_tickets.is_empty() {
        let identifiers = extra_tickets.join(", ");
        push_chip(
            &mut left,
            format!("◈ {identifiers}"),
            linear_style,
            MIN_CHIP_WIDTH,
            room,
        );
    }
    if !issue.linear_projects.is_empty() {
        let names: Vec<&str> = issue
            .linear_projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        push_chip(
            &mut left,
            format!("≡ {}", names.join(", ")),
            linear_style,
            MIN_CHIP_WIDTH,
            room,
        );
    }
    if !issue.github_issue_links.is_empty() {
        let numbers = issue.gh_issue_numbers();
        let text = numbers
            .iter()
            .map(|n| format!("#{}", n))
            .collect::<Vec<_>>()
            .join(", ");
        // Marker only: a fully closed set dims, it never moves the card.
        let all_closed = issue.github_issue_links.iter().all(|l| l.closed);
        let style = if all_closed {
            styles::dim_style()
        } else {
            linear_style
        };
        push_chip(&mut left, format!("GH {text}"), style, MIN_CHIP_WIDTH, room);
    }
    left
}

/// The bottom border's right end: the link and comment counts, then
/// uncommitted changes, a pruned worktree, open ports and days without
/// activity. The counts always stay; the rest drop, oldest first, when the
/// card is narrow.
fn bottom_indicators(ctx: &CardContext, room: usize) -> Vec<Span<'static>> {
    let issue = ctx.issue;
    let mut indicators = Vec::new();
    if let Some(text) = pruned_indicator_text(issue) {
        indicators.push(text);
    }
    if ctx.ports.is_some_and(|ports| !ports.is_empty()) {
        indicators.push("🔌".to_string());
    }
    if let Some(idle) = ctx.project.idle_for(issue, crate::clock::unix_now()) {
        indicators.push(format!("idle {}d", idle / 86_400));
    }
    if let Some(changes) = ctx
        .git_status
        .map(WorktreeStatus::tracked_changes)
        .filter(|changes| *changes > 0)
    {
        indicators.push(format!("{changes} uncommitted"));
    }
    let mut spans: Vec<Span<'static>> = link_badge(issue)
        .into_iter()
        .chain(comments_badge(ctx.project.unresolved_comments(issue)))
        .flat_map(|badge| [badge, Span::raw(" ")])
        .collect();
    let badges_width: usize = spans.iter().map(Span::width).sum();
    // Leave the PR summary at least half the border.
    while !indicators.is_empty()
        && badges_width + Span::raw(indicators.join(" ")).width() + 2 > room / 2
    {
        indicators.remove(0);
    }
    if indicators.is_empty() {
        spans.pop();
    } else {
        spans.push(Span::styled(indicators.join(" "), styles::dim_style()));
    }
    spans
}

/// "pruned 3d ago" indicator. Only shown when the issue has been pruned and
/// no new worktree has been attached since.
fn pruned_indicator_text(issue: &Issue) -> Option<String> {
    if issue.worktree.is_some() {
        return None;
    }
    let pruned_at = issue.pruned_at?;
    let now = crate::clock::unix_now();
    Some(format!(
        "pruned {}",
        humanize_age(now.saturating_sub(pruned_at))
    ))
}

pub(crate) fn humanize_age(secs: u64) -> String {
    if secs < 60 {
        return "just now".to_string();
    }
    if secs < 3600 {
        return format!("{}m ago", secs / 60);
    }
    if secs < 86_400 {
        return format!("{}h ago", secs / 3600);
    }
    if secs < 30 * 86_400 {
        return format!("{}d ago", secs / 86_400);
    }
    format!("{}mo ago", secs / (30 * 86_400))
}

/// A card's PRs: a one-line summary for the bottom border, and a row for each
/// PR with a problem when the card holds more than one.
#[derive(Default)]
struct PrView {
    summary: Vec<Span<'static>>,
    problems: Vec<Line<'static>>,
}

/// Most PR problem rows a card shows; the rest are counted in the summary.
fn max_problem_rows(card_size: CardSize) -> usize {
    match card_size {
        CardSize::Full => 2,
        CardSize::Medium => 1,
    }
}

fn pr_view(ctx: &CardContext, width: usize, card_size: CardSize) -> PrView {
    let live = &ctx.project.live;
    if live.gh_missing {
        return PrView::default();
    }
    if let Some(number) = ctx.issue.github_stack.filter(|_| !live.stacks_unsupported) {
        let Some(stack) = ctx.project.attached_stack(ctx.issue) else {
            let mut summary = vec![Span::styled(
                format!("Stack #{number}"),
                styles::dim_style(),
            )];
            if !live.github_loading() {
                summary.push(Span::styled(
                    format!(" · {}", live.missing_github_status()),
                    styles::dim_style(),
                ));
            }
            return PrView {
                summary: fit_spans(summary, width),
                problems: Vec::new(),
            };
        };
        let label = format!("{} PRs", stack.pull_requests.len());
        let mut view = members_view(ctx, &stack.pull_requests, label, width, card_size);
        if !live.stacks_available && !live.github_loading() {
            view.summary.push(Span::styled(
                format!(" · {}", live.missing_github_status()),
                styles::dim_style(),
            ));
            view.summary = fit_spans(view.summary, width);
        }
        return view;
    }

    let members = ctx.project.linked_pr_members(ctx.issue);
    match members.as_slice() {
        [] => match ctx.pr {
            Some(pr) => single_pr_view(ctx, pr.number, width),
            None => PrView::default(),
        },
        [member] => single_pr_view(ctx, member.number, width),
        members => {
            let label = format!("{} PRs", members.len());
            members_view(ctx, members, label, width, card_size)
        }
    }
}

/// One PR, all in the border: its number, what's off with it (or its
/// progress when nothing is) and its diff size.
fn single_pr_view(ctx: &CardContext, number: u32, width: usize) -> PrView {
    let pr = ctx
        .project
        .pr_by_number(number)
        .or_else(|| ctx.pr.filter(|pr| pr.number == number));
    let mut summary = vec![Span::styled(format!("#{number}"), styles::dim_style())];
    match pr {
        None if ctx.project.live.github_loading() => {}
        None => summary.push(Span::styled(
            format!(" · {}", ctx.project.live.missing_github_status()),
            styles::dim_style(),
        )),
        Some(pr) if pr.state != PrState::Open => {
            let (label, color) = styles::pr_state_style(&pr.state);
            summary.push(Span::styled(
                format!(" {label}"),
                Style::default().fg(color),
            ));
        }
        Some(pr) => {
            match pr_problem(pr) {
                Some((reason, color)) => summary.push(Span::styled(
                    format!(" {reason}"),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )),
                None => summary.extend(pr_progress(pr)),
            }
            if pr.is_draft && pr_problem(pr).is_some() {
                summary.push(Span::styled(" draft", styles::dim_style()));
            }
            // A draft's size is still moving, so it isn't shown yet.
            if !pr.is_draft {
                summary.extend(diffstat(pr.additions, pr.deletions));
            }
        }
    }
    PrView {
        summary: fit_spans(summary, width),
        problems: Vec::new(),
    }
}

/// Several PRs: a row for each open one with a problem, up to the card's
/// limit, and a border summary with the count, the merged ones, those with CI
/// still running and how many problems didn't get a row.
fn members_view(
    ctx: &CardContext,
    members: &[GithubStackPullRequest],
    label: String,
    width: usize,
    card_size: CardSize,
) -> PrView {
    let mut problems = Vec::new();
    let mut unshown = 0;
    let (mut merged, mut running) = (0, 0);
    for member in members {
        if member.state == PrState::Merged {
            merged += 1;
        }
        if member.state != PrState::Open {
            continue;
        }
        let Some(pr) = ctx.project.pr_by_number(member.number) else {
            continue;
        };
        let Some((reason, color)) = pr_problem(pr) else {
            running += usize::from(pr.checks == Some(ChecksStatus::Pending));
            continue;
        };
        if problems.len() == max_problem_rows(card_size) {
            unshown += 1;
            continue;
        }
        let row = vec![
            Span::styled(format!("#{}", pr.number), styles::dim_style()),
            Span::styled(
                format!(" {reason}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
        ];
        problems.push(Line::from(fit_spans(row, width)));
    }

    let mut summary = vec![Span::styled(label, Style::default().fg(Color::Cyan))];
    if merged > 0 {
        summary.push(Span::styled(
            format!(" · {merged} merged"),
            styles::dim_style(),
        ));
    }
    if running > 0 {
        summary.push(Span::styled(
            format!(" · {running} CI running"),
            styles::dim_style(),
        ));
    }
    if unshown > 0 {
        summary.push(Span::styled(
            format!(" · +{unshown} more"),
            Style::default().fg(Color::Red),
        ));
    }
    PrView {
        summary: fit_spans(summary, width),
        problems,
    }
}

/// What's wrong with an open PR, in words, or `None` when nothing is.
fn pr_problem(pr: &PrStatus) -> Option<(&'static str, Color)> {
    if pr.state != PrState::Open {
        return None;
    }
    let failing = matches!(pr.checks, Some(ChecksStatus::Failure | ChecksStatus::Error));
    let changes = pr.review == Some(ReviewDecision::ChangesRequested);
    match (failing, changes) {
        (true, true) => return Some(("CI failed, changes requested", Color::Red)),
        (true, false) => return Some(("CI failed", Color::Red)),
        (false, true) => return Some(("changes requested", Color::Red)),
        (false, false) => {}
    }
    if pr.merge_blocker == Some(MergeBlocker::Conflicts) {
        return Some(("conflict", Color::Yellow));
    }
    if pr.merge_queue == Some(MergeQueueState::Failed) {
        return Some(("queue failed", Color::Red));
    }
    None
}

/// Where a PR without problems stands: a draft, waiting for review, CI still
/// running, or approved.
fn pr_progress(pr: &PrStatus) -> Option<Span<'static>> {
    if pr.is_draft {
        return Some(Span::styled(" draft", styles::dim_style()));
    }
    if pr.review == Some(ReviewDecision::ReviewRequired) {
        return Some(Span::styled(
            " review pending",
            Style::default().fg(Color::Yellow),
        ));
    }
    if pr.checks == Some(ChecksStatus::Pending) {
        return Some(Span::styled(" CI running", styles::dim_style()));
    }
    if pr.review == Some(ReviewDecision::Approved) {
        return Some(Span::styled(" approved", Style::default().fg(Color::Green)));
    }
    None
}

fn diffstat(additions: u32, deletions: u32) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!(" +{additions}"), Style::default().fg(Color::Green)),
        Span::styled(format!("/-{deletions}"), Style::default().fg(Color::Red)),
    ]
}

pub(crate) fn pr_spans(pr: &PrStatus) -> Vec<Span<'static>> {
    if pr.state != PrState::Open {
        let (label, color) = styles::pr_state_style(&pr.state);
        return vec![Span::styled(
            format!(" {label}"),
            Style::default().fg(color),
        )];
    }
    let mut spans = Vec::new();
    let (checks, checks_color) = styles::checks_icon(pr.checks);
    let (review, review_color) = styles::review_icon(pr.review);
    spans.push(Span::styled(
        format!(" {checks}"),
        Style::default().fg(checks_color),
    ));
    spans.push(Span::styled(
        format!(" {review}"),
        Style::default().fg(review_color),
    ));
    if pr.is_draft {
        spans.push(Span::styled(" draft", styles::dim_style()));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    fn issue_with_tickets(tickets: &[&str]) -> Issue {
        let mut issue = Issue::new(
            "bork-1",
            "Fix bug",
            Column::InProgress,
            crate::types::AgentKind::Claude,
        );
        issue.linear_links = tickets
            .iter()
            .map(|ticket| crate::types::LinkedLinear::from_identifier(ticket.to_string()))
            .collect();
        issue
    }

    #[test]
    fn heading_shows_the_ticket_when_there_is_one() {
        assert_eq!(card_heading(&issue_with_tickets(&[])), "bork-1");
        assert_eq!(card_heading(&issue_with_tickets(&["ABC-12"])), "ABC-12");
        assert_eq!(
            card_heading(&issue_with_tickets(&["ABC-12", "ABC-13", "ENG-4"])),
            "ABC-12 +2"
        );
    }

    #[test]
    fn display_title_drops_ticket_and_commit_type_prefixes() {
        let cases = [
            (
                "[ABC-123] feat(parser): read nested lists",
                "Read nested lists",
            ),
            ("[ENG-123] refactor: move flags", "Move flags"),
            ("fix(upload)!: stop the retry loop", "Stop the retry loop"),
            ("feat: add the review queue", "Add the review queue"),
            ("[ABC-12] Blank settings page", "Blank settings page"),
            (
                "Blank settings page on small screens",
                "Blank settings page on small screens",
            ),
            ("Plan: Q3-roadmap-2", "Plan: Q3-roadmap-2"),
            (
                "[draft] feat: keep the bracket",
                "[draft] feat: keep the bracket",
            ),
            ("feat: ", "feat: "),
            (
                "[ABC-12] lowercase after the ticket",
                "Lowercase after the ticket",
            ),
            (
                "lowercase hand-written title",
                "lowercase hand-written title",
            ),
        ];
        for (title, shown) in cases {
            assert_eq!(display_title(title), shown, "for {title:?}");
        }
    }

    #[test]
    fn a_chip_with_wide_characters_stays_within_its_room() {
        let mut left = vec![Span::raw("  ")];

        push_chip(
            &mut left,
            "≡ 🚀🚀🚀🚀🚀 launch".into(),
            Style::default(),
            MIN_CHIP_WIDTH,
            12,
        );
        push_chip(
            &mut left,
            "◆ Roadmap".into(),
            Style::default(),
            MIN_MISSION_CHIP_WIDTH,
            12,
        );

        let width: usize = left.iter().map(Span::width).sum();
        assert_eq!(left.len(), 3, "the second chip has no room left");
        assert!(width <= 13, "chip plus its trailing space fit: {width}");
        assert_eq!(left[1].content, "≡ 🚀🚀...");
    }

    fn roll_up_text(hidden: usize, need_you: usize, room: usize) -> String {
        roll_up_spans(hidden, need_you, room)
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn roll_up_badge_spells_out_the_counts_when_there_is_room() {
        assert_eq!(roll_up_text(5, 2, 40), "▸ 5 hidden, 2 need you");
        assert_eq!(roll_up_text(5, 0, 40), "▸ 5 hidden");
    }

    #[test]
    fn roll_up_badge_shortens_on_a_narrow_card() {
        assert_eq!(roll_up_text(5, 2, 21), "▸5 !2");
        assert_eq!(roll_up_text(5, 0, 9), "▸5");
    }

    #[test]
    fn humanize_age_seconds() {
        assert_eq!(humanize_age(0), "just now");
        assert_eq!(humanize_age(30), "just now");
    }

    #[test]
    fn humanize_age_minutes() {
        assert_eq!(humanize_age(60), "1m ago");
        assert_eq!(humanize_age(3599), "59m ago");
    }

    #[test]
    fn humanize_age_hours() {
        assert_eq!(humanize_age(3600), "1h ago");
        assert_eq!(humanize_age(86_399), "23h ago");
    }

    #[test]
    fn humanize_age_days() {
        assert_eq!(humanize_age(86_400), "1d ago");
        assert_eq!(humanize_age(7 * 86_400), "7d ago");
    }

    #[test]
    fn humanize_age_months() {
        assert_eq!(humanize_age(30 * 86_400), "1mo ago");
        assert_eq!(humanize_age(90 * 86_400), "3mo ago");
    }

    fn issue_for_prune_indicator(worktree: Option<&str>, pruned_at: Option<u64>) -> Issue {
        Issue {
            worktree: worktree.map(String::from),
            pruned_at,
            ..crate::test_support::test_issue("bork-1", crate::types::Column::Done)
        }
    }

    #[test]
    fn pruned_indicator_none_when_worktree_still_attached() {
        let issue = issue_for_prune_indicator(Some("wt"), Some(1_700_000_000));
        assert!(pruned_indicator_text(&issue).is_none());
    }

    #[test]
    fn pruned_indicator_none_when_never_pruned() {
        let issue = issue_for_prune_indicator(None, None);
        assert!(pruned_indicator_text(&issue).is_none());
    }

    #[test]
    fn pruned_indicator_set_when_pruned_and_detached() {
        let issue = issue_for_prune_indicator(None, Some(0));
        let text = pruned_indicator_text(&issue).expect("expected pruned indicator");
        assert!(text.starts_with("pruned "));
    }

    #[test]
    fn highlight_spans_no_query_returns_single_span() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix login bug", "", base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "Fix login bug");
    }

    #[test]
    fn highlight_spans_no_match_returns_single_span() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix login bug", "zzz", base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "Fix login bug");
    }

    #[test]
    fn highlight_spans_match_at_start() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix login bug", "fix", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "Fix");
        assert_eq!(spans[0].style, styles::search_highlight_style());
        assert_eq!(spans[1].content, " login bug");
        assert_eq!(spans[1].style, base);
    }

    #[test]
    fn highlight_spans_match_at_end() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix login bug", "bug", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "Fix login ");
        assert_eq!(spans[0].style, base);
        assert_eq!(spans[1].content, "bug");
        assert_eq!(spans[1].style, styles::search_highlight_style());
    }

    #[test]
    fn highlight_spans_match_in_middle() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix login bug", "log", base);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].content, "Fix ");
        assert_eq!(spans[1].content, "log");
        assert_eq!(spans[1].style, styles::search_highlight_style());
        assert_eq!(spans[2].content, "in bug");
    }

    #[test]
    fn highlight_spans_case_insensitive() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("FIX Login", "fix", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "FIX");
        assert_eq!(spans[0].style, styles::search_highlight_style());
    }

    #[test]
    fn highlight_spans_full_match() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix", "fix", base);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "Fix");
        assert_eq!(spans[0].style, styles::search_highlight_style());
    }

    #[test]
    fn highlight_spans_first_occurrence_only() {
        let base = Style::default().fg(Color::White);
        let spans = highlight_spans("Fix the fix", "fix", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "Fix");
        assert_eq!(spans[0].style, styles::search_highlight_style());
        assert_eq!(spans[1].content, " the fix");
        assert_eq!(spans[1].style, base);
    }
}
