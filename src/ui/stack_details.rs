use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::{App, Project, StackDetailsState};
use crate::text::count_of;
use crate::types::{GithubStackPullRequest, PrState, StackPosition};
use crate::ui::{card, picker, status_bar, styles};

pub fn render(frame: &mut Frame, app: &App) {
    let Some(details) = app.stack_details() else {
        return;
    };
    let Some(project) = app.find_project(&details.project_id) else {
        return;
    };
    let Some(issue) = project
        .issues
        .iter()
        .find(|issue| issue.id == details.issue_id)
    else {
        return;
    };
    let is_stack = issue.github_stack.is_some();
    if is_stack && (project.live.gh_missing || project.live.stacks_unsupported) {
        return;
    }
    let size = frame.area();
    let width = size.width.saturating_sub(4).min(100);
    let height = size.height.saturating_sub(4).min(24);
    if width < 10 || height < 5 {
        return;
    }
    let title = match issue.github_stack {
        Some(number) => format!("Stack #{number} · {}", issue.id),
        None => format!("PRs · {}", issue.id),
    };
    let inner = styles::popup(frame, &title, width, height);
    let footer_area = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);

    let refresh_error = project
        .live
        .github_error
        .as_ref()
        .map(|error| format!("Refresh failed: {error} · showing last known data"));
    if !is_stack {
        let members = project.linked_pr_members(issue);
        let summary = refresh_error.unwrap_or_else(|| {
            format!(
                "{} · CI: {}",
                count_of(members.len(), "PR"),
                project.member_checks(&members).label()
            )
        });
        render_members(
            frame, app, project, details, inner, &summary, &members, true,
        );
        return;
    }
    let Some(stack) = project.attached_stack(issue) else {
        let loading = project.live.github_loading();
        if !loading {
            frame.render_widget(
                Paragraph::new(format!(
                    "Stack {} · {}",
                    project.live.missing_github_status(),
                    project.live.github_error.as_deref().unwrap_or("")
                )),
                inner,
            );
        }
        let hints: &[(&str, &str)] = if loading {
            &[("Esc", "close")]
        } else {
            &[("P", "refresh"), ("Esc", "close")]
        };
        let fetching = loading && project.live.github_fetching();
        let hint_area = status_bar::footer_with_spinner(frame, app, footer_area, fetching);
        frame.render_widget(Paragraph::new(styles::key_hints(hints)), hint_area);
        return;
    };
    let summary = if let Some(error) = refresh_error {
        error
    } else if project.live.stacks_available {
        format!(
            "{} · base {} · CI: {}",
            count_of(stack.pull_requests.len(), "PR"),
            stack.base_ref,
            project.stack_checks(stack).label()
        )
    } else {
        "Showing last known members · P refresh".to_string()
    };
    render_members(
        frame,
        app,
        project,
        details,
        inner,
        &summary,
        &project.detail_members(issue),
        false,
    );
}

/// `group_by_stack` puts a header above each run of PRs from one stack, for
/// linked PRs that can span several stacks.
#[allow(clippy::too_many_arguments)]
fn render_members(
    frame: &mut Frame,
    app: &App,
    project: &Project,
    details: &StackDetailsState,
    inner: Rect,
    summary: &str,
    members: &[GithubStackPullRequest],
    group_by_stack: bool,
) {
    let selected = details.selected.min(members.len().saturating_sub(1));
    let missing_statuses = members
        .iter()
        .filter(|pr| pr.state == PrState::Open && project.pr_by_number(pr.number).is_none())
        .count();
    let loading =
        project.live.github_fetching() && (missing_statuses > 0 || project.live.pr_refreshing);
    frame.render_widget(
        Paragraph::new(styles::truncate(summary, inner.width as usize)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let list_area = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(3),
    );
    let row_width = picker::list_row_width(list_area);
    let positions: Vec<_> = members
        .iter()
        .map(|member| project.pr_stack_position(member.number))
        .collect();
    let show_headers = group_by_stack && positions.iter().any(Option::is_some);
    let mut rows = Vec::with_capacity(members.len());
    let mut selected_row = 0;
    for (index, (member, position)) in members.iter().zip(&positions).enumerate() {
        let stack = position.map(|position| position.stack);
        let previous_stack = index
            .checked_sub(1)
            .map(|previous| positions[previous].map(|position| position.stack));
        if show_headers && previous_stack != Some(stack) {
            rows.push(group_header(stack));
        }
        if index == selected {
            selected_row = rows.len();
        }
        let checked = details.checked.contains(&member.number);
        rows.push(member_line(project, member, *position, checked, row_width));
    }
    picker::render_list(frame, list_area, rows, selected_row);
    let footer_area = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    let content_area = status_bar::footer_with_spinner(frame, app, footer_area, loading);
    let footer = if let Some((message, _)) = app.message() {
        Line::styled(message, styles::dim_style())
    } else {
        let mut footer = picker::footer_line(
            &[
                ("Space", "pick"),
                ("Enter", "open"),
                ("o", "open all"),
                ("R", "review"),
                ("P", "refresh"),
                ("Esc", "close"),
            ],
            selected,
            members.len(),
            content_area.width as usize,
        );
        if !details.checked.is_empty() {
            footer.spans.insert(
                0,
                Span::styled(
                    format!("{} picked  ", details.checked.len()),
                    styles::dim_style(),
                ),
            );
        }
        footer
    };
    frame.render_widget(Paragraph::new(footer), content_area);
}

fn group_header(stack: Option<u32>) -> Line<'static> {
    let text = match stack {
        Some(number) => format!("Stack #{number}"),
        None => "Not in a stack".to_string(),
    };
    Line::from(Span::styled(
        text,
        Style::default()
            .fg(styles::ACCENT)
            .add_modifier(Modifier::BOLD),
    ))
}

fn member_line(
    project: &Project,
    member: &GithubStackPullRequest,
    position: Option<StackPosition>,
    checked: bool,
    row_width: usize,
) -> Line<'static> {
    let pr = project.pr_by_number(member.number);
    let mut status_spans = if member.state != PrState::Open {
        vec![Span::styled(
            format!(" {}", member.state),
            styles::dim_style(),
        )]
    } else if pr.is_none() && project.live.github_loading() {
        Vec::new()
    } else {
        pr.map(card::pr_spans).unwrap_or_else(|| {
            vec![Span::styled(
                format!(" {}", project.live.missing_github_status()),
                styles::dim_style(),
            )]
        })
    };
    if project.review_pending_for(member.number) {
        status_spans.push(Span::styled(
            " · your review",
            Style::default().fg(styles::ACCENT),
        ));
    }
    let checkbox = if checked { "[x]" } else { "[ ]" };
    let position = position
        .map(|position| format!("{}/{} ", position.position, position.size))
        .unwrap_or_default();
    let prefix = Span::styled(
        format!("{checkbox} {position}#{} ", member.number),
        styles::dim_style(),
    );
    let title = pr
        .map(|pr| pr.title.as_str())
        .unwrap_or(&member.head_branch);
    let mut fixed = vec![&prefix];
    fixed.extend(&status_spans);
    let budget = picker::remaining_width(row_width, &fixed).saturating_sub(1);
    let mut spans = vec![prefix, Span::raw(styles::truncate(title, budget))];
    spans.extend(status_spans);
    Line::from(spans)
}
