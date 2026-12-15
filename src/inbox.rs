//! Messages between cards. `bork msg send <card> <text>` appends a line to the
//! card's inbox (`.bork/inbox/<id>.jsonl`); the card's agent reads it with
//! `bork msg read`, or gets it injected by its prompt hook. Nothing is typed
//! into a pane except a one-line nudge, and only while the agent is idle.
//!
//! The reader's place is a byte offset in `.bork/inbox/<id>.read`, so a
//! message sent while another is being read is never lost.
//!
//! Next to the mailbox, cards that are linked to each other tell one another
//! about the events that matter to a neighbour: a PR opened or merged, a move
//! to Code Review or Done. Missions have their own notes, so two members of
//! the same mission don't message each other.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::app::Project;
use crate::clock::unix_now;
use crate::types::{AgentStatus, Column, PrState};

/// Longest message, in characters.
const MAX_MESSAGE_CHARS: usize = 4000;

/// Shortest gap between two nudges to one agent.
pub const NUDGE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub at: u64,
    pub from: String,
    pub text: String,
}

fn inbox_dir(project_root: &Path) -> PathBuf {
    project_root.join(".bork").join("inbox")
}

fn log_path(project_root: &Path, id: &str) -> PathBuf {
    inbox_dir(project_root).join(format!("{}.jsonl", id.to_lowercase()))
}

fn offset_path(project_root: &Path, id: &str) -> PathBuf {
    inbox_dir(project_root).join(format!("{}.read", id.to_lowercase()))
}

/// Ids become file names, so only what an issue id is made of is allowed.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Append a message to `to`'s inbox. `from` is a card id or `user`.
pub fn send(project_root: &Path, from: &str, to: &str, text: &str) -> anyhow::Result<()> {
    let text = text.trim();
    if text.is_empty() {
        anyhow::bail!("the message is empty");
    }
    if text.chars().count() > MAX_MESSAGE_CHARS {
        anyhow::bail!("the message is over {MAX_MESSAGE_CHARS} characters; save it to a file and send the path");
    }
    if !valid_id(to) || !valid_id(from) {
        anyhow::bail!("not a card id: {to}");
    }
    let message = Message {
        at: unix_now(),
        from: from.to_string(),
        text: text.to_string(),
    };
    let mut line = serde_json::to_string(&message)?;
    line.push('\n');

    fs::create_dir_all(inbox_dir(project_root))?;
    // One write call in append mode keeps concurrent senders' lines whole.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(project_root, to))?
        .write_all(line.as_bytes())?;
    Ok(())
}

fn read_offset(project_root: &Path, id: &str) -> u64 {
    fs::read_to_string(offset_path(project_root, id))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// The messages after `offset`, and the offset just past the last complete
/// line (a line still being written is left for the next read).
fn messages_after(project_root: &Path, id: &str, offset: u64) -> (Vec<Message>, u64) {
    let Ok(bytes) = fs::read(log_path(project_root, id)) else {
        return (Vec::new(), offset);
    };
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    if start >= bytes.len() {
        return (Vec::new(), offset.min(bytes.len() as u64));
    }
    let mut end = start;
    let mut messages = Vec::new();
    for line in bytes[start..].split_inclusive(|b| *b == b'\n') {
        if line.last() != Some(&b'\n') {
            break;
        }
        end += line.len();
        if let Ok(message) = serde_json::from_slice::<Message>(line) {
            messages.push(message);
        }
    }
    (messages, end as u64)
}

/// The unread messages of `id`, without marking them read.
pub fn peek(project_root: &Path, id: &str) -> Vec<Message> {
    messages_after(project_root, id, read_offset(project_root, id)).0
}

pub fn has_unread(project_root: &Path, id: &str) -> bool {
    let size = fs::metadata(log_path(project_root, id)).map_or(0, |meta| meta.len());
    size > read_offset(project_root, id) && !peek(project_root, id).is_empty()
}

/// The unread messages of `id`, marking them read.
pub fn take(project_root: &Path, id: &str) -> anyhow::Result<Vec<Message>> {
    let (messages, end) = messages_after(project_root, id, read_offset(project_root, id));
    if end != read_offset(project_root, id) {
        fs::create_dir_all(inbox_dir(project_root))?;
        crate::config::atomic_write(&offset_path(project_root, id), end.to_string().as_bytes())?;
    }
    Ok(messages)
}

/// Messages as an agent reads them.
pub fn format_messages(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        out.push_str(&format!(
            "From {} ({}):\n{}\n\n",
            message.from,
            crate::missions::local_minute(message.at),
            message.text
        ));
    }
    out.trim_end().to_string()
}

/// Typed into an idle agent's input, so it stays on one line.
pub fn nudge_text(from: &[Message]) -> String {
    let mut senders: Vec<&str> = from.iter().map(|m| m.from.as_str()).collect();
    senders.dedup();
    format!(
        "New bork message from {}. Read it with `bork msg read` and act on it if it concerns your task.",
        senders.join(", ")
    )
}

// ---------------------------------------------------------------------------
// Events between linked cards.

/// What a neighbour needs to know about a card, as of the last check.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CardSnapshot {
    column: Column,
    pr_number: Option<u32>,
    merged: bool,
}

/// The messages that turn `before` into `after`.
fn link_events(before: &CardSnapshot, after: &CardSnapshot) -> Vec<String> {
    let mut events = Vec::new();
    if before.pr_number.is_none() {
        if let Some(number) = after.pr_number {
            events.push(format!("opened PR #{number}"));
        }
    }
    if after.merged && !before.merged {
        match after.pr_number {
            Some(number) => events.push(format!("PR #{number} merged")),
            None => events.push("PR merged".to_string()),
        }
    }
    if after.column != before.column && matches!(after.column, Column::CodeReview | Column::Done) {
        events.push(format!("moved to {}", after.column));
    }
    events
}

fn snapshots() -> &'static Mutex<HashMap<(PathBuf, String), CardSnapshot>> {
    static SNAPSHOTS: OnceLock<Mutex<HashMap<(PathBuf, String), CardSnapshot>>> = OnceLock::new();
    SNAPSHOTS.get_or_init(Default::default)
}

fn nudged_at() -> &'static Mutex<HashMap<(PathBuf, String), Instant>> {
    static NUDGED: OnceLock<Mutex<HashMap<(PathBuf, String), Instant>>> = OnceLock::new();
    NUDGED.get_or_init(Default::default)
}

impl Project {
    /// Tell linked cards what each card did since the last check. A card seen
    /// for the first time only records its snapshot, so starting the TUI
    /// messages nobody.
    pub fn send_link_events(&self) {
        if !self.live.pr_poll_done {
            return;
        }
        let root = &self.config.project_root;
        let mut snapshots = snapshots().lock().unwrap_or_else(|e| e.into_inner());
        for issue in &self.issues {
            if issue.linked_issues.is_empty() {
                continue;
            }
            let pr = self.pr_for(issue);
            let now = CardSnapshot {
                column: issue.column,
                pr_number: pr.map(|pr| pr.number),
                merged: pr.is_some_and(|pr| pr.state == PrState::Merged),
            };
            let key = (root.clone(), issue.id.clone());
            let Some(before) = snapshots.insert(key, now.clone()) else {
                continue;
            };
            for event in link_events(&before, &now) {
                for neighbour in &issue.linked_issues {
                    let Some(other) = self
                        .issues
                        .iter()
                        .find(|other| other.id.eq_ignore_ascii_case(neighbour))
                    else {
                        continue;
                    };
                    // Missions already note their members' events.
                    if issue.mission_id.is_some() && issue.mission_id == other.mission_id {
                        continue;
                    }
                    let _ = send(root, &issue.id, &other.id, &format!("{} {event}", issue.id));
                }
            }
        }
    }

    /// Cards whose agent is idle at its prompt with unread messages and that
    /// get one of `slots`, and the text to type for each. Marks them nudged.
    pub fn take_inbox_nudges(
        &self,
        now: Instant,
        slots: &mut crate::automation::Slots,
    ) -> Vec<(String, String)> {
        let root = &self.config.project_root;
        let mut nudged = nudged_at().lock().unwrap_or_else(|e| e.into_inner());
        let mut nudges = Vec::new();
        for issue in &self.issues {
            if !issue.kind.is_agentic() {
                continue;
            }
            let session = issue.session_name(&self.config.project_name);
            if !self.is_session_alive(&session)
                || self.resolved_agent_status(issue) != AgentStatus::Idle
                || !has_unread(root, &issue.id)
            {
                continue;
            }
            let key = (root.clone(), issue.id.clone());
            if nudged
                .get(&key)
                .is_some_and(|at| now.duration_since(*at) < NUDGE_INTERVAL)
            {
                continue;
            }
            if !slots.take() {
                continue;
            }
            nudged.insert(key, now);
            nudges.push((session, nudge_text(&peek(root, &issue.id))));
        }
        nudges
    }
}

/// Send link events and type due nudges, as far as `slots` allow, for every
/// board. The typing runs on
/// a thread, since it can wait on the multiplexer.
pub(crate) fn deliver(app: &crate::app::App, slots: &mut crate::automation::Slots) {
    let now = Instant::now();
    for project in &app.projects {
        project.send_link_events();
        let nudges = project.take_inbox_nudges(now, slots);
        if nudges.is_empty() {
            continue;
        }
        let root = project.config.project_root.clone();
        std::thread::spawn(move || {
            let mut failures = Vec::new();
            for (session, text) in nudges {
                if crate::external::mux::session_attached(&session) {
                    continue;
                }
                if let Err(e) = crate::ops::type_into_agent(&root, &session, &text) {
                    failures.push(format!("{session} not nudged about a message: {e:#}"));
                }
            }
            crate::config::append_error_log(&root, &failures);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn an_idle_agent_is_nudged_only_when_a_slot_is_free() {
        let dir = root();
        let config = crate::config::AppConfig {
            project_name: "bork".into(),
            project_root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let issue = crate::types::Issue::new(
            "bork-1",
            "Fix CI",
            Column::InProgress,
            crate::types::AgentKind::Claude,
        );
        let session = issue.session_name("bork");
        let state = crate::config::AppState {
            issues: vec![issue],
            ..Default::default()
        };
        let mut project = Project::new(config, state);
        project.live.active_sessions.insert(session.clone());
        project.live.agent_statuses.insert(
            session,
            crate::types::AgentStatusInfo {
                status: AgentStatus::Idle,
                activity: None,
                updated_at: 0,
            },
        );
        send(dir.path(), "user", "bork-1", "CI is failing").unwrap();
        let now = Instant::now();

        let held =
            project.take_inbox_nudges(now, &mut crate::automation::Slots::new(true, None, 0));
        let sent =
            project.take_inbox_nudges(now, &mut crate::automation::Slots::new(false, None, 0));

        assert!(held.is_empty());
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn a_message_is_read_once() {
        let dir = root();
        send(dir.path(), "bork-1", "bork-2", "migration is 0042").unwrap();
        send(dir.path(), "user", "bork-2", "and rebase first").unwrap();

        assert!(has_unread(dir.path(), "bork-2"));
        assert_eq!(peek(dir.path(), "bork-2").len(), 2);
        let taken = take(dir.path(), "bork-2").unwrap();
        assert_eq!(taken[0].from, "bork-1");
        assert_eq!(taken[1].text, "and rebase first");
        assert!(!has_unread(dir.path(), "bork-2"));
        assert!(take(dir.path(), "bork-2").unwrap().is_empty());

        send(dir.path(), "bork-1", "bork-2", "one more").unwrap();
        assert_eq!(take(dir.path(), "bork-2").unwrap().len(), 1);
    }

    #[test]
    fn an_unfinished_line_waits_for_the_next_read() {
        let dir = root();
        send(dir.path(), "bork-1", "bork-2", "whole").unwrap();
        let mut file = OpenOptions::new()
            .append(true)
            .open(log_path(dir.path(), "bork-2"))
            .unwrap();
        file.write_all(br#"{"at":1,"from":"x","te"#).unwrap();

        assert_eq!(take(dir.path(), "bork-2").unwrap().len(), 1);
        assert!(take(dir.path(), "bork-2").unwrap().is_empty());
    }

    #[test]
    fn inboxes_are_per_card_and_ids_are_checked() {
        let dir = root();
        send(dir.path(), "bork-1", "BORK-2", "hi").unwrap();
        assert!(has_unread(dir.path(), "bork-2"));
        assert!(!has_unread(dir.path(), "bork-3"));
        assert!(send(dir.path(), "bork-1", "../x", "hi").is_err());
        assert!(send(dir.path(), "bork-1", "bork-2", "  ").is_err());
    }

    #[test]
    fn link_events_name_what_a_neighbour_cares_about() {
        let before = CardSnapshot {
            column: Column::InProgress,
            pr_number: None,
            merged: false,
        };
        let opened = CardSnapshot {
            column: Column::CodeReview,
            pr_number: Some(7),
            merged: false,
        };
        assert_eq!(
            link_events(&before, &opened),
            vec!["opened PR #7", "moved to Code Review"]
        );
        let merged = CardSnapshot {
            column: Column::Done,
            merged: true,
            ..opened.clone()
        };
        assert_eq!(
            link_events(&opened, &merged),
            vec!["PR #7 merged", "moved to Done"]
        );
        assert!(link_events(&merged, &merged).is_empty());
        let back = CardSnapshot {
            column: Column::Todo,
            ..before.clone()
        };
        assert!(link_events(&before, &back).is_empty());
    }

    #[test]
    fn the_nudge_names_each_sender_once() {
        let message = |from: &str| Message {
            at: 0,
            from: from.into(),
            text: "x".into(),
        };
        assert!(nudge_text(&[message("a"), message("a"), message("b")])
            .starts_with("New bork message from a, b."));
    }
}
