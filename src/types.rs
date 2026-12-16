use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

/// Parse the CLI name of a `ValueEnum` (`Column`, `AgentMode`, `IssueKind`)
/// outside a clap flag, e.g. a config value or a positional argument. Takes
/// the same names and aliases as the flags, ignoring case and surrounding
/// whitespace. The error lists the accepted names.
pub fn parse_value_enum<T: ValueEnum>(value: &str) -> Result<T, String> {
    T::from_str(value.trim(), true).map_err(|_| {
        let names: Vec<String> = T::value_variants()
            .iter()
            .filter_map(ValueEnum::to_possible_value)
            .map(|possible| possible.get_name().to_string())
            .collect();
        format!("unknown value '{value}' (expected {})", names.join(", "))
    })
}

/// [`AgentKind::parse`] with an error that lists the agents, for `--agent`
/// flags and `bork config set`. Agent names come from the provider registry,
/// so `AgentKind` is not a `ValueEnum`.
pub fn parse_agent_kind(value: &str) -> Result<AgentKind, String> {
    AgentKind::parse(value).ok_or_else(|| {
        format!(
            "Unknown agent '{}'. Options: {}",
            value,
            crate::external::agent::display_names_csv()
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
pub enum Column {
    #[serde(alias = "Planning")]
    #[value(aliases = ["to-do", "to_do"])]
    Todo,
    #[value(aliases = ["in_progress", "inprogress"])]
    InProgress,
    #[value(aliases = ["code_review", "codereview", "review"])]
    CodeReview,
    Done,
}

impl Column {
    pub const ALL: [Column; 4] = [
        Column::Todo,
        Column::InProgress,
        Column::CodeReview,
        Column::Done,
    ];

    pub fn index(self) -> usize {
        match self {
            Column::Todo => 0,
            Column::InProgress => 1,
            Column::CodeReview => 2,
            Column::Done => 3,
        }
    }

    pub fn from_index(i: usize) -> Option<Column> {
        match i {
            0 => Some(Column::Todo),
            1 => Some(Column::InProgress),
            2 => Some(Column::CodeReview),
            3 => Some(Column::Done),
            _ => None,
        }
    }

    pub fn next(self) -> Option<Column> {
        Column::from_index(self.index() + 1)
    }

    pub fn prev(self) -> Option<Column> {
        if self.index() == 0 {
            None
        } else {
            Column::from_index(self.index() - 1)
        }
    }
}

impl fmt::Display for Column {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Column::Todo => write!(f, "To Do"),
            Column::InProgress => write!(f, "In Progress"),
            Column::CodeReview => write!(f, "Code Review"),
            Column::Done => write!(f, "Done"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AgentKind {
    OpenCode,
    Claude,
    Codex,
    Pi,
    Cursor,
}

impl AgentKind {
    pub const ALL: [AgentKind; 5] = [
        AgentKind::OpenCode,
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
    ];

    /// The exec / PATH-probe name for this agent, sourced from the provider
    /// registry so binary names live in one place.
    pub fn command(self) -> &'static str {
        crate::external::agent::binary(self)
    }

    /// Whether this agent has bork-managed plan/build/yolo modes. Pi has a
    /// single mode, so the dialog hides the mode picker for it. Sourced from
    /// the provider registry.
    pub fn has_modes(self) -> bool {
        crate::external::agent::has_modes(self)
    }

    /// Quick-pick model aliases for the dialog's Model field, cheapest first.
    /// Empty means the field is hidden and `--model` is only reachable via
    /// `bork issue start/update --model <value>` with a provider-specific
    /// string. Only Claude's aliases are stable enough across agent releases
    /// to hardcode; the others vary too much by provider/version.
    pub fn known_models(self) -> &'static [&'static str] {
        match self {
            AgentKind::Claude => &["haiku", "sonnet", "opus", "fable"],
            AgentKind::OpenCode | AgentKind::Codex | AgentKind::Pi | AgentKind::Cursor => &[],
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        AgentKind::ALL
            .into_iter()
            .find(|kind| crate::external::agent::parse_aliases(*kind).contains(&value.as_str()))
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", crate::external::agent::display_name(*self))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ValueEnum)]
pub enum AgentMode {
    Plan,
    Build,
    /// Claude/Codex-only: launches with dangerous no-prompt mode
    Yolo,
}

impl AgentMode {
    /// Cycles Plan → Build → Plan (for OpenCode, which has no yolo mode).
    pub fn toggle(self) -> Self {
        match self {
            AgentMode::Plan => AgentMode::Build,
            AgentMode::Build | AgentMode::Yolo => AgentMode::Plan,
        }
    }

    /// Cycles Plan → Build → Yolo → Plan (for Claude and Codex).
    pub fn next_for_yolo_agents(self) -> Self {
        match self {
            AgentMode::Plan => AgentMode::Build,
            AgentMode::Build => AgentMode::Yolo,
            AgentMode::Yolo => AgentMode::Plan,
        }
    }
}

impl fmt::Display for AgentMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentMode::Plan => write!(f, "plan"),
            AgentMode::Build => write!(f, "build"),
            AgentMode::Yolo => write!(f, "yolo"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrImportSource {
    Authored,
    ReviewRequested,
}

impl fmt::Display for PrImportSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrImportSource::Authored => write!(f, "authored"),
            PrImportSource::ReviewRequested => write!(f, "review"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
pub enum IssueKind {
    #[default]
    Agentic,
    #[value(name = "todo", aliases = ["non-agentic", "nonagentic"])]
    NonAgentic,
    /// Coordinates work across multiple bork issues: maintains a plan file,
    /// spawns issues via `bork issue start`, and monitors their agents.
    #[value(aliases = ["orch", "planner"])]
    Orchestrator,
    /// An orchestrator that leads a mission: member cards join it through
    /// `Issue.mission_id`, and it keeps mission context under `plans/<id>/`
    /// so mission control can be replaced.
    Mission,
    /// A Cursor cloud agent. Runs on Cursor's VMs, so it has no tmux session
    /// and no worktree; its state lives in `Issue.cloud`. Not agentic in the
    /// `is_agentic` sense, so no local launch path (including bulk start)
    /// ever picks it up.
    #[value(skip)]
    Cloud,
}

impl IssueKind {
    /// Whether this kind launches a local agent session.
    pub fn is_agentic(self) -> bool {
        matches!(self, Self::Agentic | Self::Orchestrator | Self::Mission)
    }

    /// Whether this kind coordinates other issues from the project root:
    /// no worktree, no PR links, and a coordinator prompt.
    pub fn is_coordinator(self) -> bool {
        matches!(self, Self::Orchestrator | Self::Mission)
    }

    /// Whether this kind can link Linear projects. Single owner of the
    /// "coordinators only" rule the dialog, picker, CLI and prompt follow.
    pub fn links_linear_projects(self) -> bool {
        self.is_coordinator()
    }
}

impl fmt::Display for IssueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Agentic => write!(f, "Agentic"),
            Self::NonAgentic => write!(f, "Todo"),
            Self::Orchestrator => write!(f, "Orchestrator"),
            Self::Mission => write!(f, "Mission"),
            Self::Cloud => write!(f, "Cloud"),
        }
    }
}

/// Shown when a kind change is refused by [`Issue::kind_change_allowed`].
pub const CLOUD_KIND_LOCKED: &str =
    "cloud issues can't change kind, and other issues can't become cloud issues";

/// Status of a Cursor cloud agent run. Stored as Cursor's own string, and
/// any value bork doesn't know becomes `Unknown` instead of failing to load:
/// the API is beta and a new status must not break `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum CloudRunStatus {
    Creating,
    Running,
    Finished,
    Error,
    Cancelled,
    Expired,
    Unknown(String),
}

impl CloudRunStatus {
    /// Map a run status onto the card status and its activity text.
    /// `error` is the run's (already redacted) error message, if any.
    fn card_status<'a>(&'a self, error: Option<&'a str>) -> (AgentStatus, Option<&'a str>) {
        match self {
            Self::Creating => (AgentStatus::Busy, Some("starting VM")),
            Self::Running => (AgentStatus::Busy, Some("running")),
            Self::Finished => (AgentStatus::Idle, None),
            Self::Error => (AgentStatus::Error, error),
            Self::Cancelled => (AgentStatus::Idle, Some("cancelled")),
            Self::Expired => (AgentStatus::Stopped, Some("expired")),
            Self::Unknown(raw) => (AgentStatus::Idle, Some(raw.as_str())),
        }
    }
}

impl From<String> for CloudRunStatus {
    fn from(raw: String) -> Self {
        match raw.as_str() {
            "CREATING" => Self::Creating,
            "RUNNING" => Self::Running,
            "FINISHED" => Self::Finished,
            "ERROR" => Self::Error,
            "CANCELLED" => Self::Cancelled,
            "EXPIRED" => Self::Expired,
            _ => Self::Unknown(raw),
        }
    }
}

impl From<CloudRunStatus> for String {
    fn from(status: CloudRunStatus) -> Self {
        match status {
            CloudRunStatus::Creating => "CREATING".to_string(),
            CloudRunStatus::Running => "RUNNING".to_string(),
            CloudRunStatus::Finished => "FINISHED".to_string(),
            CloudRunStatus::Error => "ERROR".to_string(),
            CloudRunStatus::Cancelled => "CANCELLED".to_string(),
            CloudRunStatus::Expired => "EXPIRED".to_string(),
            CloudRunStatus::Unknown(raw) => raw,
        }
    }
}

/// Durable facts about a Cursor cloud agent, persisted on `Issue.cloud`.
/// In-flight run state lives in `LiveState.cloud_runs` instead.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAgent {
    /// `bc-<uuid>`, minted by bork before the create request.
    pub agent_id: String,
    /// False until Cursor confirms the agent exists.
    #[serde(default)]
    pub created: bool,
    /// Latest run bork knows about.
    #[serde(default)]
    pub run_id: Option<String>,
    /// The agent's Cursor web page.
    #[serde(default)]
    pub url: Option<String>,
    pub repo_url: String,
    #[serde(default)]
    pub starting_ref: Option<String>,
    /// Branch Cursor pushed to, shown on the card only.
    #[serde(default)]
    pub branch: Option<String>,
    /// Last terminal run status seen.
    #[serde(default)]
    pub last_run_status: Option<CloudRunStatus>,
    #[serde(default)]
    pub archived: bool,
    /// The agent was deleted in Cursor (GET returned 404).
    #[serde(default)]
    pub gone: bool,
}

/// Live, never-persisted state of a cloud agent's latest run, keyed by agent
/// id in `LiveState.cloud_runs`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloudRunInfo {
    pub status: Option<CloudRunStatus>,
    /// Redacted error from the run, or from a failed create attempt.
    pub error: Option<String>,
}

/// Card status and activity text for a Cloud issue. Never looks at tmux.
/// `enabled` is the `cloud_agents` flag; `run` is the issue's entry in
/// `LiveState.cloud_runs`, if the poller has reported one.
pub fn cloud_card_status<'a>(
    enabled: bool,
    cloud: Option<&'a CloudAgent>,
    run: Option<&'a CloudRunInfo>,
) -> (AgentStatus, Option<&'a str>) {
    if !enabled {
        return (AgentStatus::Stopped, Some("cloud agents disabled"));
    }
    let Some(cloud) = cloud else {
        return (AgentStatus::Stopped, Some("no cloud agent"));
    };
    let run_error = run.and_then(|info| info.error.as_deref());
    if !cloud.created {
        if run_error.is_some() {
            return (AgentStatus::Error, run_error);
        }
        return (AgentStatus::Busy, Some("submitting"));
    }
    if cloud.gone {
        return (AgentStatus::Stopped, Some("deleted in Cursor"));
    }
    if cloud.archived {
        return (AgentStatus::Stopped, Some("archived"));
    }
    let status = run
        .and_then(|info| info.status.as_ref())
        .or(cloud.last_run_status.as_ref());
    match status {
        Some(status) => status.card_status(run_error),
        // Created, but no run status seen yet: the first run is starting.
        None => (AgentStatus::Busy, None),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentStatus {
    Stopped,
    Idle,
    Busy,
    WaitingInput,
    WaitingPermission,
    WaitingApproval,
    Error,
}

impl AgentStatus {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Stopped => "◌",
            Self::Idle => "○",
            Self::Busy => "●",
            Self::WaitingInput | Self::WaitingPermission | Self::WaitingApproval => "◈",
            Self::Error => "✗",
        }
    }
}

impl fmt::Display for AgentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "stopped"),
            Self::Idle => write!(f, "idle"),
            Self::Busy => write!(f, "busy"),
            Self::WaitingInput => write!(f, "waiting for input"),
            Self::WaitingPermission => write!(f, "needs permission"),
            Self::WaitingApproval => write!(f, "needs approval"),
            Self::Error => write!(f, "error"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatusInfo {
    pub status: AgentStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeStatus {
    pub staged: usize,
    /// Unstaged changes, untracked files included.
    pub unstaged: usize,
    /// Of `unstaged`, the untracked files. Tools drop generated files into
    /// worktrees, so these don't say the work is unsaved the way edits do.
    pub untracked: usize,
}

impl WorktreeStatus {
    /// Untracked files count: removing the worktree would lose them too.
    pub fn is_clean(&self) -> bool {
        self.staged == 0 && self.unstaged == 0
    }

    /// Staged and unstaged edits to tracked files.
    pub fn tracked_changes(&self) -> usize {
        self.staged + self.unstaged - self.untracked
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedLinear {
    pub id: String,
    pub identifier: String,
    pub url: String,
    #[serde(default)]
    pub imported: bool,
}

impl LinkedLinear {
    /// A link known only by its identifier, for when Linear can't be asked
    /// for the rest. `Project::linear_url` works out a URL for these.
    pub fn bare(identifier: &str) -> Self {
        Self {
            id: String::new(),
            identifier: identifier.to_uppercase(),
            url: String::new(),
            imported: false,
        }
    }
}

/// A Linear project tied to an orchestrator issue. Projects have no
/// `VIL-123`-style identifier; `slug` is the `slugId` from the project URL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedLinearProject {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub imported: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedGithubPr {
    pub number: u32,
    #[serde(default)]
    pub imported: bool,
    #[serde(default)]
    pub import_source: Option<PrImportSource>,
}

/// A GitHub issue as listed in the import picker: number, title, and a
/// truncated body for future prompt use. PRs never appear here — the
/// GraphQL `issues` connection only holds real issues.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GithubIssueSummary {
    pub number: u32,
    pub title: String,
    #[serde(default)]
    pub body: String,
}

/// A GitHub issue (not a PR) tied to a bork card. Attached with
/// `--gh <number>` or `bork integration attach-gh`. The closed state is a
/// marker only: the card never moves columns on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedGithubIssue {
    pub number: u32,
    #[serde(default)]
    pub imported: bool,
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackReviewImport {
    pub stack_number: u32,
    pub requested_prs: Vec<u32>,
    pub generated_prompt: String,
}

/// Original auto-import values used to identify cards safe to reconcile into a stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrImportBaseline {
    pub title: String,
    pub prompt: Option<String>,
    pub agent_kind: AgentKind,
    /// Missing in states saved before imports followed `default_mode`; those
    /// cards were always created in plan mode.
    #[serde(default = "plan_mode")]
    pub agent_mode: AgentMode,
    pub number: u32,
    pub source: PrImportSource,
    /// The Linear ticket bork attached from the PR title's `[ABC-123]`, part
    /// of what an untouched import looks like.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear_identifier: Option<String>,
}

/// The Linear ticket a title names in its leading `[ABC-123]`. Branch
/// names are not read: `utf-8-fix` or `branch-2` look just like tickets.
/// Ids with the board's own prefix are bork card ids (`[BORK-501]`), not
/// tickets.
pub fn linear_identifier_in_title(title: &str, board_prefix: &str) -> Option<String> {
    let (inside, _) = title.trim_start().strip_prefix('[')?.split_once(']')?;
    let ticket = LinearIdentifier::parse(inside.trim())?;
    if ticket.team.eq_ignore_ascii_case(board_prefix) {
        return None;
    }
    Some(ticket.to_string())
}

/// A Linear ticket identifier, `TEAM-123`, with the team key uppercased.
/// Its parts are safe to splice into a GraphQL query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearIdentifier {
    pub team: String,
    pub number: u32,
}

impl LinearIdentifier {
    pub fn parse(text: &str) -> Option<Self> {
        let (team, number) = text.split_once('-')?;
        let team_ok = (2..=10).contains(&team.len())
            && team.starts_with(|c: char| c.is_ascii_alphabetic())
            && team.chars().all(|c| c.is_ascii_alphanumeric());
        let digits_only = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit());
        if !team_ok || !digits_only {
            return None;
        }
        Some(Self {
            team: team.to_ascii_uppercase(),
            number: number.parse().ok()?,
        })
    }
}

impl fmt::Display for LinearIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.team, self.number)
    }
}

impl LinkedLinear {
    /// A link known only by its identifier, as attached from a PR title or
    /// the CLI. Its Linear id and url stay empty until the TUI's Linear
    /// worker looks the ticket up (`Project::fill_linear_links`), so code
    /// that acts on the ticket in Linear or opens it must skip it until then.
    pub fn from_identifier(identifier: String) -> Self {
        Self {
            id: String::new(),
            identifier,
            url: String::new(),
            imported: false,
        }
    }
}

fn plan_mode() -> AgentMode {
    AgentMode::Plan
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: IssueKind,
    pub column: Column,
    pub agent_kind: AgentKind,
    pub agent_mode: AgentMode,
    /// Model override passed to the agent CLI as `--model <value>`. `None`
    /// means the agent's own default. Free-form since model names/aliases
    /// vary per agent and change independently of bork releases. Cleared on
    /// agent switch, since model names are agent-specific.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub prompt: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub done_at: Option<u64>,
    /// Last time bork saw this card active: a column move, an agent status
    /// change or a PR update. Saved so the card's idle time survives its
    /// session ending. `None` until bork first sees the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_at: Option<u64>,
    /// Agent session IDs keyed by the agent that created them. Switching
    /// agents keeps every agent's session resumable; only the entry for the
    /// current `agent_kind` is ever used to resume.
    #[serde(default)]
    pub sessions: BTreeMap<AgentKind, String>,
    /// Directory, relative to the project root, each agent's recorded session
    /// started in. Agents scope resumable conversations to their launch
    /// directory, so a resume has to start there again. A session with no
    /// entry started in the project root itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_dirs: BTreeMap<AgentKind, String>,
    /// Timestamp of the last time this issue's worktree was pruned.
    /// Cleared when a new worktree is assigned.
    #[serde(default)]
    pub pruned_at: Option<u64>,
    /// The worktree an archive removed while the card stayed, so the next
    /// launch can recreate it. Cleared when a worktree is attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_worktree: Option<ReleasedWorktree>,
    /// Whether the worktree setup script has run for this issue. Set when a
    /// launch command that included the setup prefix was sent — independent
    /// of session-id capture, which is best effort and can miss.
    #[serde(default)]
    pub setup_ran: bool,

    // --- New multi-link fields ---
    #[serde(default)]
    pub linear_links: Vec<LinkedLinear>,
    /// Linear projects this orchestrator drives. Only orchestrators carry
    /// these; `set_kind` clears them when the issue leaves that kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linear_projects: Vec<LinkedLinearProject>,
    #[serde(default)]
    pub github_pr_links: Vec<LinkedGithubPr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub github_issue_links: Vec<LinkedGithubIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_stack: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_import_baseline: Option<PrImportBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_review_import: Option<StackReviewImport>,

    /// IDs of other issues in the same project this one is tied to.
    /// Links are symmetric: each side stores the other's id.
    #[serde(default)]
    pub linked_issues: Vec<String>,

    /// Hides the issues linked to this orchestrator from the board (see
    /// `ops::rolled_up_group`). Only orchestrators carry it; `set_kind` clears
    /// it when the issue leaves that kind.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rolled_up: bool,

    /// Cursor cloud agent, only for `IssueKind::Cloud` issues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudAgent>,
    /// The mission (a Mission issue in the same project) this issue belongs
    /// to. Resolve it with `ops::mission_of`, which ignores an id that no
    /// longer names a mission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,

    /// On a mission: don't type notes about its members into mission
    /// control's pane (`bork mission notes <id> off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mission_notes_off: bool,

    /// Started by an agent or a hook while automatic agent work was paused
    /// or limited (`automation`): the card and its worktree exist, and the
    /// TUI launches its agent when a slot frees. Cleared on any launch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub launch_queued: bool,

    /// How often `bork msg send --wake` queued this card's agent since the
    /// user last opened its session. Stops at `max_auto_wakes`, so a fix
    /// that keeps failing can't wake the agent forever.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub auto_wakes: u32,

    /// Woken with `--close-when-done`: when the TUI ends the session,
    /// unless the user opens it first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_when: Option<CloseWhen>,

    /// Set when the card's authored PR closed while its session was still
    /// running and sync moved it to Done instead of removing it. The Done
    /// TTL leaves such a session alone, and sync never moves the card again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked_after_pr_close: bool,

    /// Linked PRs whose review request for you already brought this card
    /// back from Done, so moving it to Done again sticks. A number drops out
    /// once its request is gone, and a later request reopens the card again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_reopened_prs: Vec<u32>,

    // --- Legacy singular fields (read-only, for migration from old state.json) ---
    #[serde(default, skip_serializing)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub linear_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub linear_identifier: Option<String>,
    #[serde(default, skip_serializing)]
    pub linear_url: Option<String>,
    #[serde(default, skip_serializing)]
    pub linear_imported: bool,
    #[serde(default, skip_serializing)]
    pub pr_number: Option<u32>,
    #[serde(default, skip_serializing, alias = "github_imported")]
    pub pr_imported: bool,
    #[serde(default, skip_serializing)]
    pub pr_import_source: Option<PrImportSource>,
}

/// The user-supplied fields for a brand-new issue, shared by the CLI
/// (`ops::create_issue`) and the TUI dialog create path. Feed it to
/// [`Issue::build`] so both paths apply the same creation invariants (notably
/// stamping `done_at` for a Done-column creation).
pub struct IssueDraft {
    pub id: String,
    pub title: String,
    pub column: Column,
    pub agent_kind: AgentKind,
    pub kind: IssueKind,
    pub agent_mode: AgentMode,
    pub model: Option<String>,
    pub prompt: Option<String>,
}

/// An issue removed from the board but kept restorable until it is purged.
/// The issue is stored as it was, including its sessions, PR/Linear links and
/// `linked_issues`, so a restore can put the links on both sides back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeletedIssue {
    pub issue: Issue,
    pub deleted_at: u64,
}

impl Issue {
    /// Baseline issue with all optional/legacy fields empty. Combine with
    /// struct update syntax for variations:
    /// `Issue { prompt: Some(p), ..Issue::new(id, title, column, agent) }`.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        column: Column,
        agent_kind: AgentKind,
    ) -> Self {
        Issue {
            id: id.into(),
            title: title.into(),
            kind: IssueKind::Agentic,
            column,
            agent_kind,
            agent_mode: AgentMode::Plan,
            model: None,
            prompt: None,
            worktree: None,
            done_at: None,
            activity_at: None,
            sessions: BTreeMap::new(),
            session_dirs: BTreeMap::new(),
            pruned_at: None,
            released_worktree: None,
            setup_ran: false,
            linear_links: Vec::new(),
            linear_projects: Vec::new(),
            github_pr_links: Vec::new(),
            github_issue_links: Vec::new(),
            github_stack: None,
            pr_import_baseline: None,
            stack_review_import: None,
            linked_issues: Vec::new(),
            cloud: None,
            parked_after_pr_close: false,
            review_reopened_prs: Vec::new(),
            mission_id: None,
            mission_notes_off: false,
            launch_queued: false,
            auto_wakes: 0,
            close_when: None,
            rolled_up: false,
            session_id: None,
            linear_id: None,
            linear_identifier: None,
            linear_url: None,
            linear_imported: false,
            pr_number: None,
            pr_imported: false,
            pr_import_source: None,
        }
    }

    pub fn is_untouched_pr_import(&self) -> bool {
        let Some(baseline) = &self.pr_import_baseline else {
            return false;
        };
        // The ticket counts by identifier: bork fills in its Linear id and url
        // after import, which is not an edit.
        let ticket_unchanged = match (&baseline.linear_identifier, self.linear_links.as_slice()) {
            (None, []) => true,
            (Some(identifier), [link]) => link.identifier == *identifier,
            _ => false,
        };
        if !ticket_unchanged {
            return false;
        }
        let expected = Self {
            prompt: baseline.prompt.clone(),
            linear_links: self.linear_links.clone(),
            github_pr_links: vec![LinkedGithubPr {
                number: baseline.number,
                imported: true,
                import_source: Some(baseline.source),
            }],
            pr_import_baseline: Some(baseline.clone()),
            agent_mode: baseline.agent_mode,
            activity_at: self.activity_at,
            ..Self::new(
                &self.id,
                &baseline.title,
                Column::CodeReview,
                baseline.agent_kind,
            )
        };
        self == &expected
    }

    /// Build a fresh issue from a `draft`, stamping `done_at` with `now` when
    /// it is created directly in the Done column. Both the CLI
    /// (`ops::create_issue`) and the TUI dialog create path go through this so
    /// a Done-column creation can't drift on the timestamp (previously the
    /// TUI relied on the `Project::new` backfill to self-heal).
    pub fn build(draft: IssueDraft, now: u64) -> Self {
        let IssueDraft {
            id,
            title,
            column,
            agent_kind,
            kind,
            agent_mode,
            model,
            prompt,
        } = draft;
        Issue {
            kind,
            agent_mode,
            model,
            prompt,
            done_at: (column == Column::Done).then_some(now),
            ..Issue::new(id, title, column, agent_kind)
        }
    }

    pub fn popup_title(&self) -> String {
        format!("{}: {}", self.id, self.title)
    }

    pub fn session_name(&self, project_name: &str) -> String {
        let id = self.id.to_lowercase();
        let rex = crate::external::mux::backend() == crate::external::mux::Backend::Rex;
        let name = session_label(project_name, &id, rex);
        // A session started before Rex names dropped the repeated prefix
        // keeps its old name until it ends.
        let legacy = session_label(project_name, &id, false);
        if name != legacy && crate::external::mux::only_legacy_session_runs(&name, &legacy) {
            return legacy;
        }
        name
    }

    /// Move the issue to `column`, keeping `done_at` in sync with the Done
    /// column: it is stamped with `now` on the first entry into Done and
    /// cleared on the way out. This is the single owner of the `done_at`
    /// invariant so the CLI (`ops`) and TUI (`app`) can't drift on it. `now`
    /// is injected (unix epoch seconds) to keep the method pure and testable.
    pub fn move_to_column(&mut self, column: Column, now: u64) {
        let was_done = self.column == Column::Done;
        let now_done = column == Column::Done;
        self.column = column;
        self.activity_at = Some(now);
        if now_done && !was_done {
            self.done_at = Some(now);
        } else if !now_done && was_done {
            self.done_at = None;
        }
    }

    /// Session ID for the currently selected agent, if that agent has run
    /// before. Sessions created by other agents stay in `sessions` untouched.
    pub fn current_session_id(&self) -> Option<&str> {
        self.sessions.get(&self.agent_kind).map(String::as_str)
    }

    /// Whether forgetting `agent`'s session means killing the live tmux
    /// session: only the current agent's process is running, and re-attaching
    /// it would keep the old conversation going.
    pub fn forgetting_kills_session(&self, agent: AgentKind) -> bool {
        agent == self.agent_kind && self.sessions.contains_key(&agent)
    }

    /// Drop `agent`'s stored session so its next launch starts fresh. Callers
    /// check `forgetting_kills_session()` first and kill before forgetting.
    pub fn forget_session(&mut self, agent: AgentKind) {
        self.sessions.remove(&agent);
        self.session_dirs.remove(&agent);
    }

    /// Record `agent`'s session together with the directory it started in
    /// (`None` for the project root), so a later resume starts there too.
    pub fn record_session(&mut self, agent: AgentKind, session_id: String, dir: Option<String>) {
        self.sessions.insert(agent, session_id);
        match dir {
            Some(dir) => self.session_dirs.insert(agent, dir),
            None => self.session_dirs.remove(&agent),
        };
    }

    /// Store `session_id` as the current agent's session so its next launch
    /// resumes it.
    ///
    /// Returns `true` when the id changed. Callers should then kill any live
    /// tmux session before saving, since re-attaching it would keep a
    /// different conversation going than the one the next launch resumes.
    #[must_use]
    pub fn attach_session(&mut self, session_id: String) -> bool {
        let previous = self.sessions.insert(self.agent_kind, session_id);
        previous.as_deref() != self.current_session_id()
    }

    /// Whether a landed launch result's detected session id still applies to
    /// this issue. A kind change while detection was polling means `set_kind`
    /// invalidated everything the launch produced; an agent change means the
    /// switch's kill may have landed mid-detection, making the id suspect.
    pub fn accepts_launch_result(
        &self,
        launched_kind: IssueKind,
        launched_agent: AgentKind,
    ) -> bool {
        self.kind == launched_kind && self.agent_kind == launched_agent
    }

    /// Store what a launch produced. A kind change during the launch detached
    /// all of it (see `accepts_launch_result`); `setup_ran` ignores agent
    /// changes since the setup script is agent-independent.
    pub fn record_launch(
        &mut self,
        launched_kind: IssueKind,
        launched_agent: AgentKind,
        session_id: Option<String>,
        session_dir: Option<String>,
        setup_ran: bool,
    ) {
        if setup_ran && self.kind == launched_kind {
            self.setup_ran = true;
        }
        if let Some(sid) =
            session_id.filter(|_| self.accepts_launch_result(launched_kind, launched_agent))
        {
            self.record_session(launched_agent, sid, session_dir);
        }
    }

    /// Record a finished archive: the worktree is gone and the issue is Done.
    /// Call once the teardown (`ops::archive_teardown`) has succeeded.
    pub fn mark_archived(&mut self, now: u64) {
        self.worktree = None;
        self.move_to_column(Column::Done, now);
    }

    /// Attach a worktree to this issue. Clears the `pruned_at` marker so the
    /// "pruned" card indicator disappears, and `setup_ran` because the setup
    /// script is scoped to a worktree — a fresh checkout (re-attach after a
    /// prune or an orchestrator round-trip) needs it to run again. Every
    /// attach path must keep these fields in sync, so the invariant lives
    /// here.
    pub fn attach_worktree(&mut self, worktree: String) {
        self.worktree = Some(worktree);
        self.pruned_at = None;
        self.setup_ran = false;
        self.released_worktree = None;
    }

    pub fn detach_worktree(&mut self) {
        self.worktree = None;
    }

    /// Absolute path of the attached worktree, if one is attached.
    pub fn worktree_path_in(&self, project_root: &Path) -> Option<PathBuf> {
        Some(project_root.join(self.worktree.as_ref()?))
    }

    /// Migrate legacy singular fields into the new Vec fields.
    /// Called once after deserialization from old state.json format.
    ///
    /// Returns the legacy session id, if any, for the caller to attribute
    /// and file into `sessions` — the legacy field could hold another
    /// agent's id (the pre-map mismatch this map fixes, bork-147), and
    /// telling the owners apart needs the agents' on-disk transcript stores
    /// (`agent::LegacySessionStores`), which this module can't touch.
    #[must_use]
    pub fn migrate_legacy_fields(&mut self) -> Option<String> {
        let legacy_session = self.session_id.take();
        if legacy_session.is_some() {
            // A legacy id proves a launch happened before `setup_ran` existed,
            // so the one-time worktree setup must not run again. States with
            // a `sessions` map already store `setup_ran`, which can be false
            // next to a session (an attached one, or a re-attached worktree).
            self.setup_ran = true;
        }

        if self.linear_links.is_empty() {
            if let (Some(id), Some(identifier), Some(url)) = (
                self.linear_id.take(),
                self.linear_identifier.take(),
                self.linear_url.take(),
            ) {
                self.linear_links.push(LinkedLinear {
                    id,
                    identifier,
                    url,
                    imported: self.linear_imported,
                });
            }
        }
        self.linear_imported = false;

        if self.github_pr_links.is_empty() {
            if let Some(number) = self.pr_number.take() {
                self.github_pr_links.push(LinkedGithubPr {
                    number,
                    imported: self.pr_imported,
                    import_source: self.pr_import_source.take(),
                });
            }
        }
        self.pr_imported = false;

        legacy_session
    }

    /// Change the issue kind, clearing state the new kind invalidates.
    /// Crossing the orchestrator boundary drops all agent sessions (resuming
    /// any of them would skip the new kind's prompt); becoming an orchestrator
    /// also drops the worktree and PR links since orchestrators run at the
    /// project root and have no PR of their own; leaving it drops Linear
    /// project links, which only orchestrators carry.
    ///
    /// Returns `true` when the orchestrator boundary was crossed. Callers
    /// should then kill any live tmux session, since re-attaching it would
    /// silently resume the old agent with the previous kind's prompt.
    ///
    /// A change the kind lock forbids (see [`Issue::kind_change_allowed`]) is
    /// a no-op; callers that can report it should check first.
    #[must_use]
    pub fn set_kind(&mut self, kind: IssueKind) -> bool {
        if !self.kind_change_allowed(kind) {
            return false;
        }
        let resets_session = self.kind_change_resets_session(kind);
        self.kind = kind;
        if !resets_session {
            return false;
        }
        self.sessions.clear();
        self.session_dirs.clear();
        if kind.is_coordinator() {
            self.worktree = None;
            self.github_pr_links.clear();
            self.github_stack = None;
            self.stack_review_import = None;
        } else {
            self.linear_projects.clear();
            self.rolled_up = false;
        }
        true
    }

    /// Cloud kind is locked both ways: a Cloud card can't become anything
    /// else (that would orphan a billed remote agent) and nothing can become
    /// Cloud (a cloud agent is only created through `bork issue start --cloud`).
    pub fn kind_change_allowed(&self, kind: IssueKind) -> bool {
        self.kind == kind || (self.kind != IssueKind::Cloud && kind != IssueKind::Cloud)
    }

    /// Change the selected agent, keeping every agent's stored session
    /// resumable and clearing the agent-specific model. Returns `true` when it
    /// changed; callers must then kill any live tmux session, which is still
    /// running the old agent's process.
    #[must_use]
    pub fn set_agent_kind(&mut self, kind: AgentKind) -> bool {
        let changed = kind != self.agent_kind;
        self.agent_kind = kind;
        if changed {
            self.model = None;
        }
        changed
    }

    /// Whether changing to `kind` enters, leaves or switches coordinator kind,
    /// i.e. the issue's live session must be killed before committing the
    /// change (a re-attached session would resume the old agent with the
    /// previous kind's prompt and cwd). Single owner of the rule `set_kind`
    /// and its callers act on.
    pub fn kind_change_resets_session(&self, kind: IssueKind) -> bool {
        self.kind != kind && (self.kind.is_coordinator() || kind.is_coordinator())
    }

    pub fn has_linear(&self) -> bool {
        !self.linear_links.is_empty()
    }

    pub fn has_pr(&self) -> bool {
        !self.github_pr_links.is_empty() || self.github_stack.is_some()
    }

    /// Lowercase ids a branch made for this card can start with: the card id,
    /// and every linked Linear ticket, since bork names branches after those.
    pub fn branch_ids(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(self.id.to_lowercase()).chain(
            self.linear_links
                .iter()
                .map(|link| link.identifier.to_lowercase()),
        )
    }

    pub fn pr_numbers(&self) -> Vec<u32> {
        self.github_pr_links.iter().map(|l| l.number).collect()
    }

    /// GitHub issue (not PR) numbers linked to this card, ascending.
    pub fn gh_issue_numbers(&self) -> Vec<u32> {
        let mut numbers: Vec<u32> = self.github_issue_links.iter().map(|l| l.number).collect();
        numbers.sort_unstable();
        numbers
    }

    pub fn has_gh_issue(&self, number: u32) -> bool {
        self.github_issue_links.iter().any(|l| l.number == number)
    }

    pub fn linear_identifiers(&self) -> Vec<&str> {
        self.linear_links
            .iter()
            .map(|l| l.identifier.as_str())
            .collect()
    }

    pub fn is_any_linear_imported(&self) -> bool {
        self.linear_links.iter().any(|l| l.imported)
    }

    pub fn is_any_pr_imported(&self) -> bool {
        self.github_pr_links.iter().any(|l| l.imported)
            || self
                .stack_review_import
                .as_ref()
                .is_some_and(|import| self.github_stack == Some(import.stack_number))
    }

    pub fn primary_pr_import_source(&self) -> Option<PrImportSource> {
        if self
            .stack_review_import
            .as_ref()
            .is_some_and(|import| self.github_stack == Some(import.stack_number))
        {
            return Some(PrImportSource::ReviewRequested);
        }
        self.github_pr_links.first().and_then(|l| l.import_source)
    }

    /// Whether this card exists because someone asked for a review, as opposed
    /// to the owner's own work. Review cards group after own work in a column.
    pub fn is_review_import(&self) -> bool {
        self.primary_pr_import_source() == Some(PrImportSource::ReviewRequested)
    }

    pub fn has_pr_number(&self, number: u32) -> bool {
        self.github_pr_links.iter().any(|l| l.number == number)
    }

    pub fn has_links(&self) -> bool {
        !self.linked_issues.is_empty()
    }

    pub fn is_linked_to(&self, id: &str) -> bool {
        self.linked_issues
            .iter()
            .any(|l| l.eq_ignore_ascii_case(id))
    }

    /// Record a link to `id` on this side only, unless it's already there.
    /// `ops::set_linked` links two live issues on both sides.
    pub fn add_link(&mut self, id: &str) {
        if !self.is_linked_to(id) {
            self.linked_issues.push(id.to_string());
        }
    }

    /// Drop the link to `id` on this side only.
    pub fn remove_link(&mut self, id: &str) {
        self.linked_issues.retain(|l| !l.eq_ignore_ascii_case(id));
    }
}

// --- GitHub status and cache types ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PrState {
    #[default]
    Open,
    Closed,
    Merged,
}

impl fmt::Display for PrState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrState::Open => write!(f, "open"),
            PrState::Closed => write!(f, "closed"),
            PrState::Merged => write!(f, "merged"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChecksStatus {
    Success,
    Failure,
    Pending,
    Error,
}

/// Why GitHub's `mergeStateStatus` refuses a merge that review and checks
/// alone would allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeBlocker {
    /// `DIRTY`: the branch conflicts with its base.
    Conflicts,
    /// `BLOCKED`: a branch rule still objects, typically an unresolved
    /// conversation.
    Blocked,
    /// `BEHIND` on a base branch without a merge queue: the branch must be
    /// brought up to date before it can merge.
    Behind,
    /// `UNKNOWN`: GitHub is still computing the merge state, as it does right
    /// after every push.
    Computing,
}

/// Where an archived card's worktree was, for `worktree::recreate_released`
/// to put it back at the same path on the same branch: agents scope
/// resumable conversations to the directory they started in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasedWorktree {
    /// Relative to the project root.
    pub dir: String,
    pub branch: String,
}

/// When bork ends a session it woke (`bork msg send --wake
/// --close-when-done`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseWhen {
    /// Once its agent has worked and gone idle.
    Idle,
    /// Once its agent has worked and gone idle and its PR no longer
    /// conflicts, so an agent that stopped to ask before force-pushing
    /// stays open.
    ConflictResolved,
}

/// Where an open PR stands in a merge queue, GitHub's own or Trunk's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeQueueState {
    /// Waiting its turn, or passed and about to merge.
    Queued,
    /// The queue is running checks on it.
    Testing,
    /// The queue removed it after a failed run.
    Failed,
    /// Dequeued before it merged, by a person or by the queue.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrStatus {
    pub number: u32,
    pub title: String,
    pub url: String,
    pub author: String,
    pub state: PrState,
    pub is_draft: bool,
    pub checks: Option<ChecksStatus>,
    pub review: Option<ReviewDecision>,
    pub additions: u32,
    pub deletions: u32,
    pub head_branch: String,
    /// True when the head branch lives in a fork. Fork PRs are excluded from
    /// branch-keyed indexing since their branch names can collide with upstream.
    pub is_cross_repository: bool,
    pub merge_blocker: Option<MergeBlocker>,
    pub merge_queue: Option<MergeQueueState>,
    /// Unresolved review threads (inline comments that can be resolved).
    #[serde(default)]
    pub unresolved_threads: u32,
    /// Of `unresolved_threads`, those whose last comment is yours. Filled by
    /// a separate, cached query (`github::fill_threads_by_you`); 0 when that
    /// lookup hasn't run or failed.
    #[serde(default)]
    pub unresolved_threads_by_you: u32,
    /// Of `unresolved_threads`, those not yours that are outdated or where a
    /// bot spoke last. Filled with `unresolved_threads_by_you`.
    #[serde(default)]
    pub unresolved_threads_quiet: u32,
    /// GitHub's `updatedAt`, which moves on every new comment.
    #[serde(default)]
    pub updated_at: String,
    /// Logins currently asked for review. GitHub clears a login on review and
    /// re-adds it on a re-request, so presence here is a live ask, unlike the
    /// `involves:` search feeding `review_requested_prs`, which keeps a PR
    /// once reviewed.
    pub requested_reviewers: Vec<String>,
    #[serde(default)]
    pub stack: Option<StackPosition>,
}

impl PrStatus {
    /// Unresolved threads where someone else spoke last. A thread you
    /// commented on last waits on the other side, like your review comments
    /// on someone else's PR before the author replies.
    pub fn threads_awaiting_you(&self) -> u32 {
        self.unresolved_threads
            .saturating_sub(self.unresolved_threads_by_you)
    }

    /// Like `threads_awaiting_you`, but leaves out outdated threads and
    /// threads where a bot spoke last: the card's agent handles those.
    pub fn threads_needing_you(&self) -> u32 {
        self.threads_awaiting_you()
            .saturating_sub(self.unresolved_threads_quiet)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubStack {
    pub number: u32,
    pub url: String,
    pub base_ref: String,
    pub open: bool,
    pub pull_requests: Vec<GithubStackPullRequest>,
}

/// Where a PR sits in its GitHub stack: `position` of `size`, counted from
/// the stack's first member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackPosition {
    pub stack: u32,
    pub position: usize,
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubStackPullRequest {
    pub number: u32,
    pub state: PrState,
    pub is_draft: bool,
    pub head_branch: String,
}

/// A session's name: `{project}-{id}`. Rex shows it in its sidebar, where an
/// id that already starts with the project name (`offbeat-128`) would read
/// `offbeat-offbeat-128`, so there it stands alone.
fn session_label(project_name: &str, id: &str, rex: bool) -> String {
    if rex && id.starts_with(&format!("{}-", project_name.to_lowercase())) {
        return id.to_string();
    }
    format!("{project_name}-{id}")
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_issue;

    // --- CLI enum names ---

    #[test]
    fn parse_value_enum_takes_names_and_aliases_ignoring_case_and_spaces() {
        assert_eq!(parse_value_enum(" In_Progress "), Ok(Column::InProgress));
        assert_eq!(parse_value_enum("review"), Ok(Column::CodeReview));
        assert_eq!(parse_value_enum("to-do"), Ok(Column::Todo));
        assert_eq!(parse_value_enum("YOLO"), Ok(AgentMode::Yolo));
        assert_eq!(parse_value_enum("non-agentic"), Ok(IssueKind::NonAgentic));
        assert_eq!(parse_value_enum("planner"), Ok(IssueKind::Orchestrator));
    }

    #[test]
    fn parse_value_enum_error_lists_the_names_and_leaves_out_cloud() {
        assert_eq!(
            parse_value_enum::<IssueKind>("cloud"),
            Err(
                "unknown value 'cloud' (expected agentic, todo, orchestrator, mission)".to_string()
            )
        );
        assert_eq!(
            parse_value_enum::<Column>("later"),
            Err(
                "unknown value 'later' (expected todo, in-progress, code-review, done)".to_string()
            )
        );
    }

    // --- PR types ---

    #[test]
    fn test_pr_state_display() {
        assert_eq!(PrState::Open.to_string(), "open");
        assert_eq!(PrState::Closed.to_string(), "closed");
        assert_eq!(PrState::Merged.to_string(), "merged");
    }

    #[test]
    fn test_pr_state_equality() {
        assert_eq!(PrState::Open, PrState::Open);
        assert_ne!(PrState::Open, PrState::Closed);
    }

    #[test]
    fn test_checks_status_is_copy() {
        let a = ChecksStatus::Success;
        let b = a;
        assert_eq!(a, b);
    }

    #[test]
    fn test_review_decision_is_copy() {
        let a = ReviewDecision::Approved;
        let b = a;
        assert_eq!(a, b);
    }

    #[test]
    fn test_pr_status_clone() {
        let pr = PrStatus {
            number: 1,
            title: "Fix bug".into(),
            url: "https://github.com/test/repo/pull/1".into(),
            author: "testuser".into(),
            checks: Some(ChecksStatus::Success),
            review: Some(ReviewDecision::Approved),
            additions: 10,
            deletions: 5,
            head_branch: "main".into(),
            ..Default::default()
        };
        let cloned = pr.clone();
        assert_eq!(cloned.number, 1);
        assert_eq!(cloned.state, PrState::Open);
        assert_eq!(cloned.checks, Some(ChecksStatus::Success));
        assert_eq!(cloned.review, Some(ReviewDecision::Approved));
        assert_eq!(cloned.head_branch, "main");
    }

    // --- WorktreeStatus ---

    #[test]
    fn test_worktree_status_is_clean() {
        assert!(WorktreeStatus {
            staged: 0,
            unstaged: 0,
            untracked: 0,
        }
        .is_clean());
        assert!(!WorktreeStatus {
            staged: 1,
            unstaged: 0,
            untracked: 0,
        }
        .is_clean());
        assert!(!WorktreeStatus {
            staged: 0,
            unstaged: 1,
            untracked: 0,
        }
        .is_clean());
    }

    #[test]
    fn untracked_files_keep_a_worktree_dirty_but_are_not_tracked_changes() {
        let status = WorktreeStatus {
            staged: 1,
            unstaged: 32,
            untracked: 31,
        };

        assert!(!status.is_clean());
        assert_eq!(status.tracked_changes(), 2);
    }

    // --- Column navigation ---

    #[test]
    fn column_next_from_todo() {
        assert_eq!(Column::Todo.next(), Some(Column::InProgress));
    }

    #[test]
    fn column_next_from_done_is_none() {
        assert_eq!(Column::Done.next(), None);
    }

    #[test]
    fn column_prev_from_todo_is_none() {
        assert_eq!(Column::Todo.prev(), None);
    }

    #[test]
    fn column_prev_from_done() {
        assert_eq!(Column::Done.prev(), Some(Column::CodeReview));
    }

    #[test]
    fn column_roundtrip_index() {
        for col in Column::ALL {
            assert_eq!(Column::from_index(col.index()), Some(col));
        }
    }

    #[test]
    fn column_from_index_out_of_range() {
        assert_eq!(Column::from_index(4), None);
        assert_eq!(Column::from_index(99), None);
    }

    // --- IssueKind ---

    #[test]
    fn issue_kind_is_agentic() {
        assert!(IssueKind::Agentic.is_agentic());
        assert!(IssueKind::Orchestrator.is_agentic());
        assert!(IssueKind::Mission.is_agentic());
        assert!(!IssueKind::NonAgentic.is_agentic());
    }

    #[test]
    fn issue_kind_display() {
        assert_eq!(IssueKind::Agentic.to_string(), "Agentic");
        assert_eq!(IssueKind::NonAgentic.to_string(), "Todo");
        assert_eq!(IssueKind::Orchestrator.to_string(), "Orchestrator");
        assert_eq!(IssueKind::Mission.to_string(), "Mission");
    }

    #[test]
    fn issue_kind_orchestrator_serde_roundtrip() {
        let mut issue = test_issue("bork-1", Column::Todo);
        issue.kind = IssueKind::Orchestrator;
        let json = serde_json::to_string(&issue).unwrap();
        let back: Issue = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, IssueKind::Orchestrator);
    }

    #[test]
    fn issue_without_kind_defaults_to_agentic() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.kind, IssueKind::Agentic);
    }

    fn issue_with_session_state(kind: IssueKind) -> Issue {
        let mut issue = test_issue("bork-1", Column::InProgress);
        issue.kind = kind;
        issue.worktree = Some("bork-1-fix-bug".into());
        issue.sessions.insert(issue.agent_kind, "ses_abc".into());
        issue.github_pr_links.push(LinkedGithubPr {
            number: 42,
            imported: false,
            import_source: None,
        });
        issue
    }

    #[test]
    fn set_kind_to_orchestrator_clears_worktree_session_and_prs() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        assert!(issue.set_kind(IssueKind::Orchestrator));
        assert_eq!(issue.kind, IssueKind::Orchestrator);
        assert!(issue.worktree.is_none());
        assert!(issue.sessions.is_empty());
        assert!(issue.github_pr_links.is_empty());
    }

    #[test]
    fn set_kind_from_orchestrator_clears_session_only() {
        let mut issue = issue_with_session_state(IssueKind::Orchestrator);
        assert!(issue.set_kind(IssueKind::Agentic));
        assert!(issue.sessions.is_empty());
        assert_eq!(issue.worktree, Some("bork-1-fix-bug".into()));
        assert_eq!(issue.github_pr_links.len(), 1);
    }

    #[test]
    fn set_kind_from_orchestrator_clears_the_roll_up() {
        let mut issue = issue_with_session_state(IssueKind::Orchestrator);
        issue.rolled_up = true;
        let _ = issue.set_kind(IssueKind::Agentic);
        assert!(!issue.rolled_up);
    }

    #[test]
    fn set_kind_between_agentic_and_todo_keeps_state() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        assert!(!issue.set_kind(IssueKind::NonAgentic));
        assert_eq!(issue.worktree, Some("bork-1-fix-bug".into()));
        assert_eq!(issue.current_session_id(), Some("ses_abc"));
        assert_eq!(issue.github_pr_links.len(), 1);
    }

    #[test]
    fn set_agent_kind_reports_change_and_keeps_sessions() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        let original_agent = issue.agent_kind;
        assert!(!issue.set_agent_kind(original_agent));
        assert!(issue.set_agent_kind(AgentKind::Codex));
        assert_eq!(issue.agent_kind, AgentKind::Codex);
        assert_eq!(
            issue.sessions.get(&original_agent).map(String::as_str),
            Some("ses_abc")
        );
    }

    #[test]
    fn attaching_a_new_session_asks_to_kill_the_live_one() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        assert!(issue.attach_session("ses_new".into()));

        let mut fresh = test_issue("bork-2", Column::InProgress);
        // A live session without a recorded id is still a different conversation.
        assert!(fresh.attach_session("ses_new".into()));
    }

    #[test]
    fn attaching_the_stored_session_keeps_the_live_one() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        assert!(!issue.attach_session("ses_abc".into()));
    }

    #[test]
    fn attach_session_replaces_only_the_current_agents_session() {
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        issue.sessions.insert(AgentKind::Pi, "pi-1".into());
        assert!(issue.attach_session("ses_new".into()));
        assert_eq!(issue.current_session_id(), Some("ses_new"));
        assert_eq!(
            issue.sessions.get(&AgentKind::Pi).map(String::as_str),
            Some("pi-1")
        );
    }

    #[test]
    fn attach_worktree_resets_setup_for_fresh_checkout() {
        // A re-attached worktree is a fresh checkout: the setup script must
        // run again even though a session was recorded in the old one.
        let mut issue = issue_with_session_state(IssueKind::Agentic);
        issue.setup_ran = true;
        issue.pruned_at = Some(123);
        issue.attach_worktree("bork-1-redo".into());
        assert!(!issue.setup_ran);
        assert!(issue.pruned_at.is_none());
        assert_eq!(issue.worktree.as_deref(), Some("bork-1-redo"));
    }

    #[test]
    fn worktree_path_defaults_to_project_root_child() {
        let mut issue = Issue::new("bork-1", "Test", Column::Todo, AgentKind::OpenCode);
        issue.attach_worktree("bork-1-fix".into());

        assert_eq!(
            issue.worktree_path_in(Path::new("/projects/demo")),
            Some(PathBuf::from("/projects/demo/bork-1-fix"))
        );
    }

    #[test]
    fn worktree_path_is_none_without_a_worktree() {
        let issue = Issue::new("bork-1", "Test", Column::Todo, AgentKind::OpenCode);

        assert_eq!(issue.worktree_path_in(Path::new("/projects/demo")), None);
    }

    #[test]
    fn issue_kind_mission_serializes_as_mission() {
        let mut issue = test_issue("bork-1", Column::Todo);
        issue.kind = IssueKind::Mission;
        let json = serde_json::to_string(&issue).unwrap();
        assert!(json.contains(r#""kind":"Mission""#), "got: {json}");
        let back: Issue = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, IssueKind::Mission);
    }

    #[test]
    fn switching_between_orchestrator_and_mission_resets_the_session_only() {
        let mut issue = issue_with_session_state(IssueKind::Orchestrator);
        issue.worktree = None;
        issue.github_pr_links.clear();
        issue.linear_projects.push(LinkedLinearProject {
            id: "p1".into(),
            slug: "roadmap".into(),
            name: "Roadmap".into(),
            url: String::new(),
            imported: false,
        });

        assert!(issue.set_kind(IssueKind::Mission));

        assert!(issue.sessions.is_empty());
        assert_eq!(issue.linear_projects.len(), 1);
    }

    #[test]
    fn set_kind_same_kind_is_noop() {
        let mut issue = issue_with_session_state(IssueKind::Orchestrator);
        assert!(!issue.set_kind(IssueKind::Orchestrator));
        assert_eq!(issue.worktree, Some("bork-1-fix-bug".into()));
        assert_eq!(issue.current_session_id(), Some("ses_abc"));
    }

    // --- Issue session_name ---

    #[test]
    fn rex_session_names_drop_a_repeated_project_prefix() {
        assert_eq!(session_label("offbeat", "offbeat-128", true), "offbeat-128");
        assert_eq!(
            session_label("offbeat", "offbeat-128", false),
            "offbeat-offbeat-128"
        );
        assert_eq!(session_label("offbeat", "other-1", true), "offbeat-other-1");
    }

    #[test]
    fn session_name_uses_project_name_and_lowercases_id() {
        let issue = test_issue("BORK-3", Column::Todo);
        assert_eq!(issue.session_name("bork"), "bork-bork-3");
        assert_eq!(issue.session_name("myapp"), "myapp-bork-3");
    }

    // --- Shared done_at invariant (move_to_column / build) ---

    #[test]
    fn move_to_column_stamps_done_at_on_first_done_entry() {
        let mut issue = test_issue("bork-1", Column::InProgress);
        issue.move_to_column(Column::Done, 1700000000);
        assert_eq!(issue.column, Column::Done);
        assert_eq!(issue.done_at, Some(1700000000));
    }

    #[test]
    fn move_to_column_clears_done_at_on_leaving_done() {
        let mut issue = test_issue("bork-1", Column::Done);
        issue.done_at = Some(1700000000);
        issue.move_to_column(Column::Todo, 1700009999);
        assert_eq!(issue.column, Column::Todo);
        assert_eq!(issue.done_at, None);
    }

    #[test]
    fn move_to_column_keeps_done_at_when_staying_in_done() {
        let mut issue = test_issue("bork-1", Column::Done);
        issue.done_at = Some(1700000000);
        // Re-entering Done must not re-stamp the original completion time.
        issue.move_to_column(Column::Done, 1700009999);
        assert_eq!(issue.done_at, Some(1700000000));
    }

    #[test]
    fn move_to_column_non_done_leaves_done_at_none() {
        let mut issue = test_issue("bork-1", Column::Todo);
        issue.move_to_column(Column::InProgress, 1700000000);
        assert_eq!(issue.done_at, None);
    }

    #[test]
    fn mark_archived_drops_the_worktree_and_moves_to_done() {
        let mut issue = test_issue("bork-1", Column::InProgress);
        issue.worktree = Some("bork-1-fix".into());

        issue.mark_archived(1700000000);

        assert_eq!(issue.worktree, None);
        assert_eq!(issue.column, Column::Done);
        assert_eq!(issue.done_at, Some(1700000000));
    }

    fn draft(column: Column, prompt: Option<&str>) -> IssueDraft {
        IssueDraft {
            id: "bork-1".to_string(),
            title: "Draft".to_string(),
            column,
            agent_kind: AgentKind::OpenCode,
            kind: IssueKind::Agentic,
            agent_mode: AgentMode::Plan,
            model: None,
            prompt: prompt.map(str::to_string),
        }
    }

    #[test]
    fn build_stamps_done_at_for_done_column_creation() {
        let issue = Issue::build(draft(Column::Done, None), 1700000000);
        assert_eq!(issue.done_at, Some(1700000000));
    }

    #[test]
    fn build_leaves_done_at_none_for_non_done_creation() {
        let issue = Issue::build(draft(Column::Todo, Some("prompt")), 1700000000);
        assert_eq!(issue.done_at, None);
        assert_eq!(issue.prompt, Some("prompt".to_string()));
        assert_eq!(issue.kind, IssueKind::Agentic);
    }

    // --- Issue serialization with done_at ---

    #[test]
    fn issue_serializes_done_at_when_set() {
        let mut issue = test_issue("bork-1", Column::Done);
        issue.done_at = Some(1700000000);
        let json = serde_json::to_string(&issue).unwrap();
        assert!(json.contains("\"done_at\":1700000000"));
    }

    #[test]
    fn issue_deserializes_without_done_at_defaults_to_none() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.done_at, None);
        assert_eq!(issue.model, None);
    }

    #[test]
    fn model_roundtrips_and_is_omitted_when_unset() {
        let issue = Issue::new("bork-1", "Test", Column::Todo, AgentKind::Claude);
        assert!(!serde_json::to_string(&issue).unwrap().contains("model"));
        let issue = Issue {
            model: Some("sonnet".into()),
            ..issue
        };
        let json = serde_json::to_string(&issue).unwrap();
        let back: Issue = serde_json::from_str(&json).unwrap();
        assert_eq!(back.model.as_deref(), Some("sonnet"));
    }

    #[test]
    fn issue_deserializes_with_done_at() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Done",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "done_at": 1700000000
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.done_at, Some(1700000000));
    }

    #[test]
    fn issue_deserializes_without_pruned_at_defaults_to_none() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.pruned_at, None);
    }

    #[test]
    fn issue_roundtrips_pruned_at() {
        let mut issue = test_issue("bork-1", Column::Todo);
        issue.pruned_at = Some(1_700_000_000);
        let json = serde_json::to_string(&issue).unwrap();
        assert!(json.contains("\"pruned_at\":1700000000"));
        let roundtrip: Issue = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.pruned_at, Some(1_700_000_000));
    }

    #[test]
    fn column_deserializes_planning_alias_as_todo() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Planning",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.column, Column::Todo);
    }

    #[test]
    fn issue_ignores_unknown_fields_from_old_state() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "branch": null,
            "worktree": "main",
            "tmux_session": null,
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "agent_status": "Stopped",
            "prompt": null,
            "github_pr_number": 42,
            "github_pr_url": "https://example.com",
            "github_pr_title": "Some PR",
            "linear_state": "In Progress",
            "linear_branch": "feature/x"
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.id, "bork-1");
    }

    // --- AgentMode ---

    #[test]
    fn agent_mode_toggle_cycles_plan_build() {
        assert_eq!(AgentMode::Plan.toggle(), AgentMode::Build);
        assert_eq!(AgentMode::Build.toggle(), AgentMode::Plan);
    }

    #[test]
    fn agent_mode_toggle_yolo_returns_to_plan() {
        // Yolo falls back to Plan via toggle (OpenCode path)
        assert_eq!(AgentMode::Yolo.toggle(), AgentMode::Plan);
    }

    #[test]
    fn agent_mode_next_for_yolo_agents_full_cycle() {
        assert_eq!(AgentMode::Plan.next_for_yolo_agents(), AgentMode::Build);
        assert_eq!(AgentMode::Build.next_for_yolo_agents(), AgentMode::Yolo);
        assert_eq!(AgentMode::Yolo.next_for_yolo_agents(), AgentMode::Plan);
    }

    #[test]
    fn agent_mode_display() {
        assert_eq!(AgentMode::Plan.to_string(), "plan");
        assert_eq!(AgentMode::Build.to_string(), "build");
        assert_eq!(AgentMode::Yolo.to_string(), "yolo");
    }

    // --- AgentKind ---

    #[test]
    fn agent_kind_parse_and_display_pi() {
        assert_eq!(AgentKind::parse("pi"), Some(AgentKind::Pi));
        assert_eq!(AgentKind::parse("PI"), Some(AgentKind::Pi));
        assert_eq!(AgentKind::Pi.to_string(), "pi");
        assert_eq!(AgentKind::Pi.command(), "pi");
    }

    #[test]
    fn agent_kind_pi_has_no_modes() {
        assert!(!AgentKind::Pi.has_modes());
        assert!(AgentKind::OpenCode.has_modes());
        assert!(AgentKind::Claude.has_modes());
        assert!(AgentKind::Codex.has_modes());
    }

    #[test]
    fn agent_kind_all_includes_pi() {
        assert!(AgentKind::ALL.contains(&AgentKind::Pi));
        assert_eq!(AgentKind::ALL.len(), 5);
    }

    #[test]
    fn agent_kind_parse_cursor_accepts_aliases() {
        assert_eq!(AgentKind::parse("cursor"), Some(AgentKind::Cursor));
        assert_eq!(AgentKind::parse("CURSOR"), Some(AgentKind::Cursor));
        assert_eq!(AgentKind::parse("cursor-agent"), Some(AgentKind::Cursor));
        assert_eq!(AgentKind::parse("cursor_agent"), Some(AgentKind::Cursor));
    }

    #[test]
    fn agent_kind_cursor_binary_and_display_differ() {
        // The registry sources both: the binary is cursor-agent, but the
        // config/display token is cursor.
        assert_eq!(AgentKind::Cursor.command(), "cursor-agent");
        assert_eq!(AgentKind::Cursor.to_string(), "cursor");
    }

    #[test]
    fn agent_kind_all_includes_cursor() {
        assert!(AgentKind::ALL.contains(&AgentKind::Cursor));
        assert!(AgentKind::Cursor.has_modes());
    }

    // --- Issue sessions ---

    #[test]
    fn issue_deserializes_without_sessions_defaults_to_empty() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "worktree": "main",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert!(issue.sessions.is_empty());
        assert_eq!(issue.current_session_id(), None);
    }

    #[test]
    fn issue_serializes_and_deserializes_sessions() {
        let mut issue = test_issue("bork-1", Column::InProgress);
        issue
            .sessions
            .insert(AgentKind::OpenCode, "ses_abc123xyz".to_string());
        let json = serde_json::to_string(&issue).unwrap();
        // On-disk shape: a map keyed by agent variant name.
        assert!(json.contains(r#""sessions":{"OpenCode":"ses_abc123xyz"}"#));
        let roundtrip: Issue = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.sessions, issue.sessions);
    }

    #[test]
    fn migration_yields_legacy_session_id_for_attribution() {
        // Keying is the caller's job (agent::LegacySessionStores); types
        // only surrenders the id, marks the launch, and clears the field.
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "session_id": "ses_legacy"
        }"#;
        let mut issue: Issue = serde_json::from_str(json).unwrap();
        let legacy = issue.migrate_legacy_fields();
        assert_eq!(legacy.as_deref(), Some("ses_legacy"));
        assert_eq!(issue.session_id, None);
        // A legacy id proves a launch happened, so setup must not re-run.
        assert!(issue.setup_ran);
        // Legacy field never serializes back out.
        let out = serde_json::to_string(&issue).unwrap();
        assert!(!out.contains("\"session_id\""));
    }

    #[test]
    fn migration_keeps_a_stored_setup_ran_false_next_to_sessions() {
        // An attached session or a re-attached worktree has a session but no
        // setup run yet in this worktree; loading must not mark it as run.
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "Claude",
            "agent_mode": "Plan",
            "prompt": null,
            "worktree": "bork-1-fresh",
            "sessions": {"Claude": "uuid-attached"},
            "setup_ran": false
        }"#;
        let mut issue: Issue = serde_json::from_str(json).unwrap();
        assert_eq!(issue.migrate_legacy_fields(), None);
        assert!(!issue.setup_ran);
    }

    // --- AgentStatus ---

    #[test]
    fn test_agent_status_symbol() {
        assert_eq!(AgentStatus::Stopped.symbol(), "◌");
        assert_eq!(AgentStatus::Idle.symbol(), "○");
        assert_eq!(AgentStatus::Busy.symbol(), "●");
        assert_eq!(AgentStatus::WaitingInput.symbol(), "◈");
        assert_eq!(AgentStatus::Error.symbol(), "✗");
    }

    #[test]
    fn test_agent_mode_toggle() {
        assert_eq!(AgentMode::Plan.toggle(), AgentMode::Build);
        assert_eq!(AgentMode::Build.toggle(), AgentMode::Plan);
    }

    #[test]
    fn github_imported_alias_deserializes_as_pr_imported() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "github_imported": true
        }"#;
        let issue: Issue = serde_json::from_str(json).unwrap();
        assert!(issue.pr_imported);
    }

    #[test]
    fn migrate_legacy_linear_fields() {
        let json = r#"{
            "id": "vil-123",
            "title": "Fix auth",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "linear_id": "uuid-abc",
            "linear_identifier": "VIL-123",
            "linear_url": "https://linear.app/issue/VIL-123",
            "linear_imported": true
        }"#;
        let mut issue: Issue = serde_json::from_str(json).unwrap();
        let _ = issue.migrate_legacy_fields();
        assert_eq!(issue.linear_links.len(), 1);
        assert_eq!(issue.linear_links[0].id, "uuid-abc");
        assert_eq!(issue.linear_links[0].identifier, "VIL-123");
        assert!(issue.linear_links[0].imported);
    }

    #[test]
    fn migrate_legacy_pr_fields() {
        let json = r#"{
            "id": "bork-1",
            "title": "Fix bug",
            "column": "CodeReview",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "pr_number": 42,
            "pr_imported": true,
            "pr_import_source": "Authored"
        }"#;
        let mut issue: Issue = serde_json::from_str(json).unwrap();
        let _ = issue.migrate_legacy_fields();
        assert_eq!(issue.github_pr_links.len(), 1);
        assert_eq!(issue.github_pr_links[0].number, 42);
        assert!(issue.github_pr_links[0].imported);
        assert_eq!(
            issue.github_pr_links[0].import_source,
            Some(PrImportSource::Authored)
        );
    }

    #[test]
    fn migrate_does_not_overwrite_new_fields() {
        let json = r#"{
            "id": "bork-1",
            "title": "Test",
            "column": "Todo",
            "agent_kind": "OpenCode",
            "agent_mode": "Plan",
            "prompt": null,
            "linear_links": [{"id": "uuid-1", "identifier": "VIL-1", "url": "https://a"}],
            "linear_id": "uuid-2",
            "linear_identifier": "VIL-2",
            "linear_url": "https://b"
        }"#;
        let mut issue: Issue = serde_json::from_str(json).unwrap();
        let _ = issue.migrate_legacy_fields();
        assert_eq!(issue.linear_links.len(), 1);
        assert_eq!(issue.linear_links[0].identifier, "VIL-1");
    }

    #[test]
    fn new_format_serializes_without_legacy_fields() {
        let mut issue = test_issue("bork-1", Column::Todo);
        issue.linear_links.push(LinkedLinear {
            id: "uuid".into(),
            identifier: "VIL-1".into(),
            url: "https://a".into(),
            imported: false,
        });
        issue.github_pr_links.push(LinkedGithubPr {
            number: 42,
            imported: false,
            import_source: None,
        });
        let json = serde_json::to_string(&issue).unwrap();
        assert!(json.contains("\"linear_links\""));
        assert!(json.contains("\"github_pr_links\""));
        assert!(!json.contains("\"linear_id\""));
        assert!(!json.contains("\"pr_number\""));
    }

    // --- Cursor cloud agents (bork-214) ---

    fn cloud_agent(created: bool) -> CloudAgent {
        CloudAgent {
            agent_id: "bc-1".to_string(),
            created,
            repo_url: "https://github.com/acme/scratch".to_string(),
            ..Default::default()
        }
    }

    fn run(status: &str, error: Option<&str>) -> CloudRunInfo {
        CloudRunInfo {
            status: Some(CloudRunStatus::from(status.to_string())),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn cloud_is_not_agentic() {
        assert!(!IssueKind::Cloud.is_agentic());
        assert_eq!(IssueKind::Cloud.to_string(), "Cloud");
    }

    #[test]
    fn cloud_kind_serializes_as_plain_string() {
        assert_eq!(
            serde_json::to_string(&IssueKind::Cloud).unwrap(),
            r#""Cloud""#
        );
        let back: IssueKind = serde_json::from_str(r#""Cloud""#).unwrap();
        assert_eq!(back, IssueKind::Cloud);
    }

    #[test]
    fn issue_without_cloud_omits_the_field() {
        let issue = Issue::new("bork-1", "T", Column::Todo, AgentKind::OpenCode);
        let json = serde_json::to_string(&issue).unwrap();
        assert!(!json.contains("cloud"), "{json}");
    }

    #[test]
    fn cloud_agent_missing_optional_fields_default() {
        let agent: CloudAgent =
            serde_json::from_str(r#"{"agent_id":"bc-1","repo_url":"https://x"}"#).unwrap();
        assert_eq!(
            agent,
            CloudAgent {
                repo_url: "https://x".to_string(),
                ..cloud_agent(false)
            }
        );
    }

    #[test]
    fn cloud_run_status_round_trips_known_and_unknown_values() {
        for raw in [
            "CREATING",
            "RUNNING",
            "FINISHED",
            "ERROR",
            "CANCELLED",
            "EXPIRED",
            "SOMETHING_NEW",
        ] {
            let json = format!("\"{raw}\"");
            let status: CloudRunStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&status).unwrap(), json);
        }
        let status: CloudRunStatus = serde_json::from_str(r#""SOMETHING_NEW""#).unwrap();
        assert_eq!(status, CloudRunStatus::Unknown("SOMETHING_NEW".to_string()));
    }

    #[test]
    fn cloud_kind_is_locked_both_ways() {
        use IssueKind::{Agentic, Cloud, Mission, NonAgentic, Orchestrator};
        let cases = [
            (Cloud, Agentic, false),
            (Cloud, NonAgentic, false),
            (Cloud, Orchestrator, false),
            (Cloud, Mission, false),
            (Agentic, Cloud, false),
            (NonAgentic, Cloud, false),
            (Orchestrator, Cloud, false),
            (Mission, Cloud, false),
            (Cloud, Cloud, true),
            (Agentic, Orchestrator, true),
            (Agentic, Mission, true),
            (Orchestrator, Mission, true),
            (Agentic, NonAgentic, true),
        ];
        for (from, to, allowed) in cases {
            let mut issue = issue_with_session_state(from);
            assert_eq!(issue.kind_change_allowed(to), allowed, "{from} -> {to}");
            if !allowed {
                let before = issue.clone();
                assert!(!issue.set_kind(to));
                assert_eq!(issue, before, "{from} -> {to}");
            }
        }
    }

    #[test]
    fn cloud_status_with_flag_off_is_disabled() {
        let agent = cloud_agent(true);
        let running = run("RUNNING", None);
        assert_eq!(
            cloud_card_status(false, Some(&agent), Some(&running)),
            (AgentStatus::Stopped, Some("cloud agents disabled"))
        );
    }

    #[test]
    fn cloud_status_before_and_after_create() {
        let pending = cloud_agent(false);
        assert_eq!(
            cloud_card_status(true, Some(&pending), None),
            (AgentStatus::Busy, Some("submitting"))
        );
        let failed = CloudRunInfo {
            status: None,
            error: Some("401 unauthorized".to_string()),
        };
        assert_eq!(
            cloud_card_status(true, Some(&pending), Some(&failed)),
            (AgentStatus::Error, Some("401 unauthorized"))
        );
        // Created but nothing polled yet (the PR1 state: cloud_runs is empty).
        let created = cloud_agent(true);
        assert_eq!(
            cloud_card_status(true, Some(&created), None),
            (AgentStatus::Busy, None)
        );
        assert_eq!(
            cloud_card_status(true, None, None),
            (AgentStatus::Stopped, Some("no cloud agent"))
        );
    }

    #[test]
    fn cloud_status_gone_and_archived_win_over_runs() {
        let running = run("RUNNING", None);
        let gone = CloudAgent {
            gone: true,
            archived: true,
            ..cloud_agent(true)
        };
        assert_eq!(
            cloud_card_status(true, Some(&gone), Some(&running)),
            (AgentStatus::Stopped, Some("deleted in Cursor"))
        );
        let archived = CloudAgent {
            archived: true,
            ..cloud_agent(true)
        };
        assert_eq!(
            cloud_card_status(true, Some(&archived), Some(&running)),
            (AgentStatus::Stopped, Some("archived"))
        );
    }

    #[test]
    fn cloud_status_maps_every_run_status() {
        let agent = cloud_agent(true);
        let cases = [
            ("CREATING", AgentStatus::Busy, Some("starting VM")),
            ("RUNNING", AgentStatus::Busy, Some("running")),
            ("FINISHED", AgentStatus::Idle, None),
            ("ERROR", AgentStatus::Error, Some("boom")),
            ("CANCELLED", AgentStatus::Idle, Some("cancelled")),
            ("EXPIRED", AgentStatus::Stopped, Some("expired")),
            ("PAUSED", AgentStatus::Idle, Some("PAUSED")),
        ];
        for (raw, status, activity) in cases {
            let info = run(raw, Some("boom"));
            let (got_status, got_activity) = cloud_card_status(true, Some(&agent), Some(&info));
            assert_eq!(got_status, status, "{raw}");
            assert_eq!(got_activity, activity, "{raw}");
        }
    }

    #[test]
    fn cloud_status_falls_back_to_last_terminal_status() {
        let agent = CloudAgent {
            last_run_status: Some(CloudRunStatus::Finished),
            ..cloud_agent(true)
        };
        assert_eq!(
            cloud_card_status(true, Some(&agent), None),
            (AgentStatus::Idle, None)
        );
        let live = run("RUNNING", None);
        assert_eq!(
            cloud_card_status(true, Some(&agent), Some(&live)),
            (AgentStatus::Busy, Some("running"))
        );
    }
}
