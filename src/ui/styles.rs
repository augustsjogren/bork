use ratatui::style::{Color, Modifier, Style};

use crate::attention::Attention;
use crate::types::{AgentStatus, ChecksStatus, MergeQueueState, PrState, ReviewDecision};

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else if max > 3 {
        let end: String = s.chars().take(max - 3).collect();
        format!("{}...", end.trim_end())
    } else {
        s.chars().take(max).collect()
    }
}

/// Like [`truncate`], but `max` counts terminal columns, so free text with
/// wide characters (emoji, CJK) still fits the space it was given.
pub fn truncate_to_width(s: &str, max: usize) -> String {
    let column_width = |text: &str| ratatui::text::Span::raw(text).width();
    if column_width(s) <= max {
        return s.to_string();
    }

    let ellipsis = if max > 3 { "..." } else { "" };
    let budget = max - ellipsis.len();
    let mut end = 0;
    for (index, ch) in s.char_indices() {
        let next = index + ch.len_utf8();
        if column_width(&s[..next]) > budget {
            break;
        }
        end = next;
    }
    format!("{}{ellipsis}", s[..end].trim_end())
}

// All colors use ANSI 16 palette so they adapt to the user's terminal theme.
// Never use Color::Rgb or Color::Indexed(16+) here.
pub const ACCENT: Color = Color::Cyan;
pub const TEXT: Color = Color::Reset;
pub const DIM: Color = Color::Gray;
pub const BORDER: Color = Color::DarkGray;

pub fn column_header_style(selected: bool) -> Style {
    if selected {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT).add_modifier(Modifier::BOLD)
    }
}

pub fn card_border_style(selected: bool, marked: bool) -> Style {
    if selected {
        Style::default().fg(ACCENT)
    } else if marked {
        Style::default().fg(Color::Green)
    } else {
        // Faint, so titles and status outweigh the frames around them.
        Style::default().fg(BORDER).add_modifier(Modifier::DIM)
    }
}

/// Orchestrator cards get a magenta border so they stand out on the board.
/// Selection still wins, keeping the cursor visible.
pub fn orchestrator_card_border_style(selected: bool, marked: bool) -> Style {
    if selected {
        Style::default().fg(ACCENT)
    } else if marked {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::Magenta)
    }
}

/// Colours missions take in turn, by their place among the open missions.
/// Yellow and red mean "needs you", green marks and cyan selects, so missions
/// keep to the rest; a board with more open missions reuses them, and the
/// mission tag's text tells those apart.
const MISSION_COLORS: [Color; 4] = [
    Color::Magenta,
    Color::Blue,
    Color::LightMagenta,
    Color::LightBlue,
];

pub fn mission_color(index: usize) -> Color {
    MISSION_COLORS[index % MISSION_COLORS.len()]
}

pub fn orchestrator_badge_style() -> Style {
    Style::default().fg(Color::Magenta)
}

pub fn cloud_badge_style() -> Style {
    Style::default().fg(Color::Blue)
}

pub fn card_title_style(selected: bool) -> Style {
    if selected {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT)
    }
}

pub fn search_highlight_style() -> Style {
    Style::default().fg(Color::Yellow)
}

/// Badge for a card that needs its owner: glyph and label, colour.
pub fn attention_badge(attention: Attention) -> (&'static str, Color) {
    match attention {
        Attention::ReadyToMerge => ("\u{2713} merge", Color::Green),
        Attention::ChecksFailing => ("\u{2717} CI", Color::Red),
        Attention::ChangesRequested => ("\u{21a9} review", Color::Red),
        Attention::ChecksAndChanges => ("\u{2717} CI \u{21a9} review", Color::Red),
        Attention::NeedsRebase => ("\u{21a5} rebase", Color::Yellow),
        Attention::NeedsUpdate => ("\u{21a7} update", Color::Yellow),
        Attention::Blocked => ("\u{2298} blocked", Color::Magenta),
        Attention::Queue(MergeQueueState::Queued) => ("\u{29d6} queued", DIM),
        Attention::Queue(MergeQueueState::Testing) => ("\u{29d6} testing", Color::Blue),
        Attention::Queue(MergeQueueState::Failed) => ("\u{2717} queue failed", Color::Red),
        Attention::Queue(MergeQueueState::Cancelled) => ("\u{29d6} dequeued", Color::Yellow),
        Attention::AgentBlocked => ("\u{2691} agent blocked", Color::Yellow),
        Attention::AgentError => ("\u{2691} agent error", Color::Red),
        Attention::ReviewReady => ("\u{25c9} review ready", Color::Cyan),
        Attention::ReReview => ("\u{21bb} re-review", Color::Yellow),
    }
}

pub fn agent_status_color(status: &AgentStatus) -> Color {
    match status {
        AgentStatus::Stopped => Color::Gray,
        AgentStatus::Idle => Color::Blue,
        AgentStatus::Busy => Color::Green,
        AgentStatus::WaitingInput
        | AgentStatus::WaitingPermission
        | AgentStatus::WaitingApproval => Color::Yellow,
        AgentStatus::Error => Color::Red,
    }
}

pub fn session_alive_style() -> Style {
    Style::default().fg(Color::Green)
}

pub fn dim_style() -> Style {
    Style::default().fg(DIM)
}

pub fn statusbar_key_style() -> Style {
    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
}

pub fn statusbar_desc_style() -> Style {
    Style::default().fg(DIM)
}

pub fn pr_state_style(state: &PrState) -> (&'static str, Color) {
    match state {
        PrState::Open => ("open", Color::Green),
        PrState::Merged => ("merged", Color::Magenta),
        PrState::Closed => ("closed", Color::Red),
    }
}

pub fn checks_icon(status: Option<ChecksStatus>) -> (&'static str, Color) {
    match status {
        Some(ChecksStatus::Success) => ("✓", Color::Green),
        Some(ChecksStatus::Failure) | Some(ChecksStatus::Error) => ("✗", Color::Red),
        Some(ChecksStatus::Pending) => ("◌", Color::Yellow),
        None => ("–", Color::Gray),
    }
}

pub fn review_icon(decision: Option<ReviewDecision>) -> (&'static str, Color) {
    match decision {
        Some(ReviewDecision::Approved) => ("●", Color::Green),
        Some(ReviewDecision::ChangesRequested) => ("●", Color::Red),
        Some(ReviewDecision::ReviewRequired) => ("○", Color::Yellow),
        None => ("–", Color::Gray),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_to_width_counts_wide_characters_as_two_columns() {
        let cut = truncate_to_width("◆ 🚀🚀🚀🚀 launch", 10);

        assert_eq!(cut, "◆ 🚀🚀...");
        assert!(ratatui::text::Span::raw(cut.as_str()).width() <= 10);
        assert_eq!(truncate_to_width("short", 10), "short");
    }

    #[test]
    fn each_queue_state_has_its_own_badge() {
        let labels: std::collections::HashSet<_> = [
            MergeQueueState::Queued,
            MergeQueueState::Testing,
            MergeQueueState::Failed,
            MergeQueueState::Cancelled,
        ]
        .into_iter()
        .map(|state| attention_badge(Attention::Queue(state)).0)
        .collect();
        assert_eq!(labels.len(), 4);
    }

    #[test]
    fn test_checks_icon_success() {
        let (icon, color) = checks_icon(Some(ChecksStatus::Success));
        assert_eq!(icon, "✓");
        assert_eq!(color, Color::Green);
    }

    #[test]
    fn test_checks_icon_failure() {
        let (icon, color) = checks_icon(Some(ChecksStatus::Failure));
        assert_eq!(icon, "✗");
        assert_eq!(color, Color::Red);
    }

    #[test]
    fn test_checks_icon_error() {
        let (icon, color) = checks_icon(Some(ChecksStatus::Error));
        assert_eq!(icon, "✗");
        assert_eq!(color, Color::Red);
    }

    #[test]
    fn test_checks_icon_pending() {
        let (icon, color) = checks_icon(Some(ChecksStatus::Pending));
        assert_eq!(icon, "◌");
        assert_eq!(color, Color::Yellow);
    }

    #[test]
    fn test_checks_icon_none() {
        let (icon, color) = checks_icon(None);
        assert_eq!(icon, "–");
        assert_eq!(color, Color::Gray);
    }

    #[test]
    fn test_review_icon_approved() {
        let (icon, color) = review_icon(Some(ReviewDecision::Approved));
        assert_eq!(icon, "●");
        assert_eq!(color, Color::Green);
    }

    #[test]
    fn test_review_icon_changes_requested() {
        let (icon, color) = review_icon(Some(ReviewDecision::ChangesRequested));
        assert_eq!(icon, "●");
        assert_eq!(color, Color::Red);
    }

    #[test]
    fn test_review_icon_review_required() {
        let (icon, color) = review_icon(Some(ReviewDecision::ReviewRequired));
        assert_eq!(icon, "○");
        assert_eq!(color, Color::Yellow);
    }

    #[test]
    fn test_review_icon_none() {
        let (icon, color) = review_icon(None);
        assert_eq!(icon, "–");
        assert_eq!(color, Color::Gray);
    }

    // --- truncate ---

    #[test]
    fn truncate_short_string_unchanged() {
        assert_eq!(truncate("hello", 10), "hello");
    }

    #[test]
    fn truncate_exact_length_unchanged() {
        assert_eq!(truncate("hello", 5), "hello");
    }

    #[test]
    fn truncate_adds_ellipsis() {
        assert_eq!(truncate("hello world", 8), "hello...");
    }

    #[test]
    fn truncate_drops_a_space_before_the_ellipsis() {
        assert_eq!(truncate("Transcript lane", 14), "Transcript...");
        assert_eq!(truncate_to_width("Transcript lane", 14), "Transcript...");
    }

    #[test]
    fn truncate_max_4_single_char_plus_ellipsis() {
        assert_eq!(truncate("abcdef", 4), "a...");
    }

    #[test]
    fn truncate_max_3_no_ellipsis() {
        assert_eq!(truncate("abcdef", 3), "abc");
    }

    #[test]
    fn truncate_max_2() {
        assert_eq!(truncate("abcdef", 2), "ab");
    }

    #[test]
    fn truncate_max_1() {
        assert_eq!(truncate("abcdef", 1), "a");
    }

    #[test]
    fn truncate_max_0() {
        assert_eq!(truncate("abcdef", 0), "");
    }

    #[test]
    fn truncate_empty_string() {
        assert_eq!(truncate("", 5), "");
    }

    #[test]
    fn truncate_unicode() {
        // Unicode chars count as 1 char each
        assert_eq!(truncate("héllo wörld", 8), "héllo...");
    }
}
