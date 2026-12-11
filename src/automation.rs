//! Limits on bork putting agents to work on its own: starting cards that an
//! agent or a hook asked for (`bork issue start` from a session), and typing
//! nudges into idle agents. Both can be paused machine-wide (`Z`, `bork auto
//! pause`), and `max_busy_agents` in the global config caps how many agents
//! may be busy before bork holds them back. What the user starts by hand is
//! never held.

use std::fs;
use std::path::PathBuf;

use crate::app::{App, Project};
use crate::global_config::global_config_dir;
use crate::types::{AgentStatus, CloseWhen};

/// Present while automatic agent work is paused, so the TUI and the CLI share
/// the switch and it outlives a restart.
fn pause_path() -> PathBuf {
    global_config_dir().join("agents-paused")
}

pub fn paused() -> bool {
    pause_path().exists()
}

pub fn set_paused(paused: bool) -> std::io::Result<()> {
    let path = pause_path();
    if paused {
        fs::create_dir_all(global_config_dir())?;
        fs::write(path, "")
    } else {
        match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Whether a `bork issue start` run here was asked for by an agent session or
/// a hook rather than typed by the user.
pub fn started_automatically() -> bool {
    ["BORK_ISSUE_ID", "BORK_EVENT"]
        .iter()
        .any(|var| std::env::var(var).is_ok_and(|value| !value.is_empty()))
}

/// Whether an automatic start should wait in the queue for the TUI instead of
/// launching now: while paused, or whenever a busy limit is set, since only
/// the TUI knows how many agents are busy.
pub fn queue_automatic_starts() -> bool {
    paused() || crate::config::max_busy_agents().is_some()
}

/// How many more agents bork may put to work on its own this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    /// `None` when nothing limits it.
    free: Option<usize>,
}

impl Slots {
    pub fn new(paused: bool, max_busy: Option<usize>, busy: usize) -> Slots {
        let free = if paused {
            Some(0)
        } else {
            max_busy.map(|max| max.saturating_sub(busy))
        };
        Slots { free }
    }

    /// The slots for this tick: agents busy on every board, plus launches
    /// still starting, count against `max_busy_agents`.
    pub fn for_app(app: &App) -> Slots {
        let busy = app
            .projects
            .iter()
            .flat_map(|project| {
                project.issues.iter().filter(move |issue| {
                    project.is_session_alive(&issue.session_name(&project.config.project_name))
                        && project.resolved_agent_status(issue) == AgentStatus::Busy
                })
            })
            .count();
        Slots::new(
            app.agents_paused,
            crate::config::max_busy_agents(),
            busy + app.launches_in_flight.len(),
        )
    }

    /// Use one slot, if there is one left.
    pub fn take(&mut self) -> bool {
        match &mut self.free {
            None => true,
            Some(0) => false,
            Some(free) => {
                *free -= 1;
                true
            }
        }
    }
}

impl Project {
    /// Sessions of cards woken with `--close-when-done` whose agent worked
    /// and is now idle, with their `close_when` met. Clears it. An agent
    /// waiting on a permission prompt isn't idle, so it stays open; one idle
    /// while its PR still conflicts (or GitHub hasn't worked out whether it
    /// does) stays open until that changes.
    pub fn take_finished_wakes(&mut self) -> Vec<String> {
        let mut finished = Vec::new();
        for idx in 0..self.issues.len() {
            let issue = &self.issues[idx];
            let session = issue.session_name(&self.config.project_name);
            let Some(close_when) = issue.close_when else {
                continue;
            };
            if !self.is_session_alive(&session) {
                continue;
            }
            match self.resolved_agent_status(issue) {
                AgentStatus::Busy => {
                    self.live.woken_and_busy.insert(issue.id.clone());
                }
                AgentStatus::Idle if self.live.woken_and_busy.contains(&issue.id) => {
                    let done = match close_when {
                        CloseWhen::Idle => true,
                        CloseWhen::ConflictResolved => self.pr_conflicting(issue) == Some(false),
                    };
                    if done {
                        self.live.woken_and_busy.remove(&self.issues[idx].id);
                        self.issues[idx].close_when = None;
                        self.mark_dirty();
                        finished.push(session);
                    }
                }
                _ => {}
            }
        }
        finished
    }
}

/// End the sessions of woken cards whose fix run is over, on every board.
/// Their conversation stays resumable. A session someone attached to in the
/// meantime is left open.
pub(crate) fn close_finished_wakes(app: &mut App) {
    for project in &mut app.projects {
        let sessions = project.take_finished_wakes();
        if sessions.is_empty() {
            continue;
        }
        let root = project.config.project_root.clone();
        std::thread::spawn(move || {
            let mut failures = Vec::new();
            for session in sessions {
                if crate::external::mux::session_attached(&session) {
                    continue;
                }
                if let Err(e) = crate::external::agent::terminate_session(&root, &session) {
                    failures.push(format!("{session} not closed after its wake: {e}"));
                }
            }
            crate::config::append_error_log(&root, &failures);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(mut slots: Slots, tries: usize) -> usize {
        (0..tries).filter(|_| slots.take()).count()
    }

    #[test]
    fn slots_are_what_the_limit_leaves_and_none_while_paused() {
        assert_eq!(taken(Slots::new(false, None, 9), 5), 5);
        assert_eq!(taken(Slots::new(false, Some(3), 1), 5), 2);
        assert_eq!(taken(Slots::new(false, Some(3), 4), 5), 0);
        assert_eq!(taken(Slots::new(true, None, 0), 5), 0);
    }

    #[test]
    fn the_pause_switch_is_a_file_in_the_global_config_dir() {
        let dir = tempfile::tempdir().unwrap();
        crate::global_config::with_test_config_home(dir.path(), || {
            assert!(!paused());
            set_paused(true).unwrap();
            assert!(paused());
            set_paused(false).unwrap();
            set_paused(false).unwrap();
            assert!(!paused());
        });
    }
}
