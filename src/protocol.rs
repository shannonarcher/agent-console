//! Wire protocol and state types. These mirror `server/types.ts` exactly so the
//! existing static frontend works unchanged against the Rust server.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Usage {
    pub context: u64,
    pub window: u64,
    pub input: u64,
    pub output: u64,
    pub cost: f64,
    pub turns: u64,
}

impl Default for Usage {
    fn default() -> Self {
        Usage { context: 0, window: 200_000, input: 0, output: 0, cost: 0.0, turns: 0 }
    }
}

fn default_status() -> String {
    "ended".into()
}

/// Workspace membership persists on the host. Which one is visible is local to each tab.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    #[default]
    Development,
    LifeAdmin,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TreeNode {
    #[serde(default)]
    pub workspace: Workspace,
    pub id: String,
    pub parent: Option<String>,
    pub title: String,
    pub engine: String,
    pub model: String,
    pub effort: String,
    pub perm_mode: String,
    #[serde(default)]
    pub allow_always: Vec<String>,
    /// "Ask before" rules (approvals.rs `check_ask_rule`): matching requests always get a
    /// card, in auto mode too. Children and routine runs follow their ancestors' rules too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask_rules: Vec<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub queue: Vec<String>,
    /// Rotate on every mutation, even a reorder of identical strings.
    #[serde(default = "queue_revision")]
    pub queue_revision: String,
    /// Leading messages to dispatch as individual turns before normal batching.
    #[serde(default)]
    pub queue_solo: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_images: Vec<crate::server::uploads::Image>,
    /// Who created the node when it was not the UI ("mcp"); lets the console cap and label bot-spawned agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The project folder this agent's git worktree was made from (None: it owns its folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The git branch checked out in the agent's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The console gave this agent its folder (a worktree or a new project folder). False for
    /// agents from before worktrees: they keep their folder unless another live agent holds it.
    #[serde(default)]
    pub own_folder: bool,
    /// Who the agent is (persona, instructions, rules) and its avatar. Every agent has one
    /// (filled with a default avatar on load and at creation); `bot` is the pre-1.0 name.
    #[serde(default, alias = "bot", skip_serializing_if = "Option::is_none")]
    pub profile: Option<Profile>,
    /// "<session id>#<compaction n>[:role]": that engine session was given the working context
    /// of that compaction, so resuming it does not inject it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_mark: Option<String>,
    /// The main bot: the user's default chat, which delegates long work to children.
    /// At most one top-level agent has it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub main: bool,
    /// Started by its parent's `delegate`: when a turn ends, its final message is posted
    /// to the parent as a child report.
    #[serde(default, skip_serializing_if = "is_false")]
    pub delegated: bool,
    /// Codex only: this chat's own permission choice, "bypass" (full bypass) or "console"
    /// (Codex asks and the console decides). Absent: the nearest ancestor's choice, else the
    /// console default (theme `codex_bypass`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_perms: Option<String>,
    /// Child reports and notes waiting to go to this agent with its next turn
    /// (`{kind: "report"|"note", child, text, wake}`). A report starts a turn; a note waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbox: Vec<Value>,
    /// A routine run's short-lived child: the run id ("rt-1a2b#3"). Its final message is
    /// the routine's report in its parent's chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<String>,
    /// Archived as finished with its worktree removed (everything was on a remote): the
    /// worktree's folder, re-added on its branch when the agent is restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Profile {
    #[serde(default)]
    pub persona: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub rules: Vec<String>,
    /// Missing: the agent's default avatar (see `Avatar::for_id`), filled in by `ensure_profile`.
    #[serde(default = "Avatar::unset")]
    pub avatar: Avatar,
}

/// The animated avatar: a shape (round, square, antenna, visor) and a color.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Avatar {
    #[serde(default = "default_shape")]
    pub shape: String,
    #[serde(default = "default_color")]
    pub color: String,
}

fn default_shape() -> String {
    "round".into()
}
fn default_color() -> String {
    "#7c5cff".into()
}

impl Default for Avatar {
    fn default() -> Self {
        Avatar { shape: default_shape(), color: default_color() }
    }
}

pub const AVATAR_SHAPES: &[&str] = &["round", "square", "antenna", "visor"];
pub const AVATAR_COLORS: &[&str] = &["#7c5cff", "#ff8800", "#22aa66", "#e0457b", "#2f80ed", "#c9a227"];

impl Avatar {
    /// No avatar chosen yet (a profile sent without one).
    pub fn unset() -> Avatar {
        Avatar { shape: String::new(), color: String::new() }
    }

    pub fn is_unset(&self) -> bool {
        self.shape.is_empty()
    }

    /// The default avatar of an agent: picked from its id, so it never changes on reload.
    pub fn for_id(id: &str) -> Avatar {
        let h = id.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        Avatar {
            shape: AVATAR_SHAPES[(h % AVATAR_SHAPES.len() as u64) as usize].into(),
            color: AVATAR_COLORS[((h >> 16) % AVATAR_COLORS.len() as u64) as usize].into(),
        }
    }
}

impl Profile {
    pub fn default_for(id: &str) -> Profile {
        Profile { avatar: Avatar::for_id(id), ..Profile::default() }
    }
}

fn queue_revision() -> String {
    crate::automation::random_hex(12)
}

impl TreeNode {
    pub fn queue_changed(&mut self) {
        self.queue_revision = queue_revision();
    }

    /// Gives an agent without a profile (older state, or a new node) its default one, and
    /// a profile without an avatar the agent's default avatar.
    pub fn ensure_profile(&mut self) -> bool {
        match &mut self.profile {
            Some(p) if p.avatar.is_unset() => p.avatar = Avatar::for_id(&self.id),
            Some(_) => return false,
            None => self.profile = Some(Profile::default_for(&self.id)),
        }
        true
    }
}

fn one() -> u64 {
    1
}

#[derive(Serialize, Deserialize, Debug)]
pub struct TreeFile {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub recovery: std::collections::BTreeMap<String, Recovery>,
    /// One atomic snapshot with queues and inboxes. Only set for a planned upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<UpgradeCheckpoint>,
    #[serde(default)]
    pub nodes: Vec<TreeNode>,
    #[serde(rename = "nextAgent", default = "one")]
    pub next_agent: u64,
    #[serde(rename = "nextSub", default = "one")]
    pub next_sub: u64,
    /// Sidebar sections and the manual order of top-level agents (sections.rs).
    #[serde(default)]
    pub layout: crate::sections::Layout,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct UpgradeCheckpoint {
    pub at: u64,
    pub active: std::collections::BTreeMap<String, UpgradeTurn>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpgradeTurn {
    pub images: Vec<crate::server::uploads::Image>,
    // A report can wake a parent without a corresponding user message in its log.
    pub report: Option<String>,
}

/// The actor commits these transitions together with the queue and image references.
/// Absence (including pre-recovery files) never authorizes a turn replay.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    Active {
        turn: UpgradeTurn,
        attempts: u8,
        // Redacted transcript row, so a kill between tree replacement and
        // jsonl append cannot lose the request or drain its queue twice.
        user: Option<Value>,
        blocked: bool,
    },
    Queued { attempts: u8 },
    Held,
}

impl Default for TreeFile {
    fn default() -> Self {
        TreeFile { recovery: Default::default(), upgrade: None, nodes: vec![], next_agent: 1, next_sub: 1, layout: Default::default() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AgentChoice {
    pub engine: String,
    pub model: String,
}

/// Console settings, saved in `state/theme.json` and sent in `hello`. Fields added later
/// have serde defaults, so an older file loads unchanged.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ThemeSettings {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub accent: Option<String>,
    /// Agent colours in the agent list (the avatars stay neutral there when off).
    #[serde(default)]
    pub stripe: bool,
    /// New agents: engine, model and effort used when the spawn does not name them.
    #[serde(default = "default_engine")]
    pub default_engine: String,
    #[serde(default = "default_model")]
    pub default_model: String,
    /// Missing on older settings that always wrote a Claude pair.
    #[serde(default)]
    pub fixed_default: Option<bool>,
    #[serde(default)]
    pub last_agent: Option<AgentChoice>,
    #[serde(default = "default_effort")]
    pub default_effort: String,
    /// Archive children a while after they finish their job (agents/cleanup.rs).
    #[serde(default = "yes")]
    pub auto_archive: bool,
    #[serde(default = "default_archive_after")]
    pub archive_after_min: u64,
    /// Codex agents run with full bypass (approvalPolicy "never", sandbox "danger-full-access")
    /// unless a chat chooses otherwise. Default on.
    #[serde(default = "yes")]
    pub codex_bypass: bool,
}

fn yes() -> bool {
    true
}
fn default_archive_after() -> u64 {
    10
}

fn default_theme() -> String {
    "system".into()
}
fn default_engine() -> String {
    "claude".into()
}
fn default_model() -> String {
    "sonnet".into()
}
fn default_effort() -> String {
    "high".into()
}

impl Default for ThemeSettings {
    fn default() -> Self {
        ThemeSettings {
            theme: "system".into(),
            accent: None,
            stripe: false,
            default_engine: default_engine(),
            default_model: default_model(),
            fixed_default: Some(false),
            last_agent: None,
            default_effort: default_effort(),
            auto_archive: true,
            archive_after_min: default_archive_after(),
            codex_bypass: true,
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct EngineInfo {
    pub name: String,
    pub label: String,
    pub models: Vec<String>,
    #[serde(rename = "defaultModel")]
    pub default_model: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Provider credentials found in the console's environment (removed or in use).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Engine settings for the Settings dialog (omp: providers, models; never a key).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueAction {
    Next,
    Now,
    Up,
    Down,
    Remove,
    StartQueue,
}

/// Client -> server operations.
#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientOp {
    Spawn {
        #[serde(default)]
        workspace: Workspace,
        parent: Option<String>,
        #[serde(default)]
        engine: String,
        model: Option<String>,
        effort: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
        mode: Option<String>,
        prompt: Option<String>,
        /// Profile and avatar (optional: a default avatar is picked from the id).
        #[serde(default, alias = "bot")]
        profile: Option<Profile>,
        /// Make it the main bot (top-level only).
        #[serde(default)]
        main: bool,
        /// A new or empty folder named in `cwd` is `git init`ed (default). `false` uses it
        /// as a plain folder.
        #[serde(default)]
        git_init: Option<bool>,
        /// Put the new top-level agent in this sidebar section.
        #[serde(default)]
        section: Option<String>,
    },
    /// Mark (or unmark) a top-level agent as the main bot.
    SetMain { node: String, main: bool },
    Send { node: String, text: String },
    /// Close an open task by hand (it becomes "stopped").
    TaskClose { id: String },
    /// A task of the user's own (scope user), from the task panel's Mine view.
    TaskAdd { #[serde(default)] workspace: Workspace, title: String, #[serde(default)] due: Option<String> },
    SendNow { node: String },
    QueueAction { node: String, revision: String, index: usize, action: QueueAction },
    Unqueue { node: String, index: usize },
    /// `from`: with `before`, load back at least to this seq (a history-search jump).
    Open { node: String, before: Option<u64>, after: Option<u64>, #[serde(default)] from: Option<u64> },
    /// Full-text search of one agent's history (answered with `history_hits`).
    HistorySearch { node: String, query: String },
    /// Compact the working context now, or at the end of the current turn.
    Compact { node: String },
    Approve { node: String, id: String, decision: String, message: Option<String> },
    /// Answers to a question card: question text -> label, list of labels, or free text.
    Answer { node: String, id: String, answers: Value },
    Interrupt { node: String },
    End { node: String },
    Resume { node: String },
    Archive { node: String },
    Restore { node: String },
    Delete { node: String },
    Rename { node: String, title: String },
    Mode { node: String, mode: String },
    /// Codex permissions for one chat: "bypass", "console", or "default" to follow the
    /// console default again.
    CodexPerms { node: String, mode: String },
    /// Replace an agent's "ask before" rules (one rule per entry).
    AskRules { node: String, rules: Vec<String> },
    Model { node: String, model: Option<String>, effort: Option<String> },
    Cwd { node: String, cwd: String },
    Theme { settings: Value },
    /// Outbound notifications (notify.rs): `settings` has desktop, webhook ("" removes it),
    /// reports, needs_you. `NotifyTest` sends a test notification on every channel that is on.
    NotifySave { settings: Value },
    NotifyTest,
    /// Check engine logins and connectors now (health.rs).
    HealthCheck,
    /// Save an engine's settings (omp: default_model, models, providers, provider + key).
    EngineSettings { engine: String, settings: Value },
    /// Move an agent to another engine (and model): a fresh engine session seeded from the
    /// console's history.
    Engine { node: String, engine: String, model: Option<String>, effort: Option<String> },
    /// Sign in to Codex on this machine (browser flow, or a device code), cancel that, sign out.
    CodexLogin { device: Option<bool> },
    CodexLoginCancel,
    CodexUsageWatch,
    AntigravityUsageWatch,
    CodexLogout,
    /// Profiles and memory (agents/profile.rs). `bot_save` / `bot` are the old names.
    #[serde(alias = "bot_save")]
    ProfileSave { node: String, #[serde(alias = "bot")] profile: Option<Profile> },
    MemoryGet { node: String },
    MemorySave { node: String, text: String },
    /// Memory facts (agents/factflow.rs): the user's facts and, with node, that agent's own.
    FactsList { #[serde(default)] node: Option<String>, #[serde(default)] query: Option<String> },
    /// Save a fact (no id: a new one). scope: user or agent (the node's own).
    FactSave { #[serde(default)] node: Option<String>, #[serde(default)] id: Option<String>, kind: String, scope: String, text: String },
    FactForget { #[serde(default)] node: Option<String>, id: String },
    /// The learning system (agents/knowledgeflow.rs): a project's knowledge and its libraries,
    /// proposals waiting for a decision, turning the system on for a project (or a new one from a
    /// parent), libraries, dreaming.
    KnowledgeGet { #[serde(default)] project: Option<String>, #[serde(default)] library: Option<String>, #[serde(default)] doc: Option<String>, #[serde(default)] node: Option<String> },
    ProposalDecide { id: String, approve: bool, #[serde(default)] text: Option<String>, #[serde(default)] target: Option<String> },
    KnowledgeSave { project: String, text: String },
    LibraryDocSave { library: String, name: String, text: String },
    LibraryCreate { name: String, #[serde(default)] description: Option<String> },
    LearningSet { project: String, #[serde(default)] enabled: Option<bool>, #[serde(default)] from: Option<String>, #[serde(default)] libraries: Option<Vec<String>>, #[serde(default)] writeup: Option<bool>, #[serde(default)] dreaming: Option<bool> },
    DreamingSet { project: String, enabled: bool },
    DreamNow { project: String },
    /// Routines (agents/runs.rs): create (no id; `routine.owner` names the owner) or change.
    RoutineSave { id: Option<String>, routine: Value },
    RoutineToggle { id: String, enabled: bool },
    RoutineDelete { id: String },
    RoutineRun { id: String },
    /// A routine's whole run history (hello and broadcasts carry only the last few runs).
    RoutineRuns { id: String },
    /// One agent left out of hello and tree broadcasts (an ended routine run), for this browser.
    NodeGet { node: String },
    /// The skills library (agents/skillflow.rs): read one, save its whole SKILL.md (no slug:
    /// a new skill named by its frontmatter), delete.
    SkillGet { slug: String },
    SkillSave { slug: Option<String>, text: String, #[serde(default)] why: Option<String> },
    SkillDelete { slug: String },
    /// Settings > Updates (agents/updates.rs).
    UpdateGet,
    UpdateSettings { channel: Option<String>, auto: Option<bool>, time: Option<String> },
    UpdateCheck,
    UpdateInstall { #[serde(default)] now: bool },
    UpdateRestart { #[serde(default)] now: bool },
    UpdateCancel,
    /// Cleaning up finished children (agents/cleanup.rs): what would be archived, archive
    /// these (each checked again), archive one from its report or PR card.
    CleanupPreview,
    CleanupApply { ids: Vec<String> },
    ArchiveDone { node: String },
    /// Stop a child and give it a replacement brief (a PR card's "ask to revise").
    Redirect { node: String, brief: String },
    EndIdle { #[serde(default)] workspace: Workspace },
    /// Sidebar sections (sections.rs). `node`: move that agent into the new section.
    WorkspaceMove { workspace: Workspace, node: Option<String>, section: Option<String> },
    SectionCreate { #[serde(default)] workspace: Workspace, name: String, #[serde(default)] node: Option<String>, #[serde(default)] index: Option<usize> },
    SectionRename { id: String, name: String },
    SectionCollapse { id: String, collapsed: bool },
    SectionDelete { id: String },
    ProjectMerge { source: String, keep: String },
    SectionMove { id: String, index: usize },
    /// Move a project folder before another project folder (`before`), or to the end.
    ProjectMove { path: String, #[serde(default)] before: Option<String> },
    /// Move a top-level agent into a section (None: no section), before `before` (an agent
    /// id in that list), else at `index`, else at the end.
    AgentMove { node: String, #[serde(default)] section: Option<String>, #[serde(default)] before: Option<String>, #[serde(default)] index: Option<usize> },
    /// Standing docs (standing.rs): the user saves the whole doc from the editor, runs an
    /// action (confirm: the user confirmed it in the browser), stops a running one.
    DocSave { node: String, doc: Value },
    DocRun { node: String, action: String, #[serde(default)] confirm: bool },
    DocStop { node: String, action: String },
    /// A client-side timing sample (tab switch etc.) for /metrics.
    Perf { name: String, ms: f64 },
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Unix time in milliseconds with sub-millisecond precision, for wire-delay measurement.
pub fn now_ms_f64() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}
